//! What every `*_api` module shares: running a job on a blocking thread, and
//! turning a failure into an [`HttpError`]. One definition of each, so the
//! codes, the statuses, and the texts of these answers cannot drift apart.

pub mod auth;
pub mod routes;
pub mod server;
#[cfg(test)]
pub(crate) mod test_router;

use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::http::StatusCode;
use marsa_core::codes;
use marsa_core::config::ConfigError;
use tokio::task::JoinError;

use self::routes::HttpError;

/// Runs `job` on a blocking thread, for work that touches the disk or takes a
/// `std::sync` lock that must not be held across `.await`. `what` names the
/// job in the answer and the log: a job that panics or is cancelled gives 500
/// `internal_error` with "the `what` job failed".
pub(crate) async fn blocking<T, F>(what: &'static str, job: F) -> Result<T, HttpError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, HttpError> + Send + 'static,
{
    tokio::task::spawn_blocking(job)
        .await
        .unwrap_or_else(|err| Err(job_failed(what, &err)))
}

/// The answer for a task that did not end: it panicked or was cancelled.
/// The log says which, and no more: the text of a `JoinError` carries the
/// panic's whole message, which may quote a value, past the filter of
/// `panic_log`. The message itself is written by that hook, which hides
/// what must not be logged.
pub(crate) fn job_failed(what: &str, err: &JoinError) -> HttpError {
    let how = if err.is_panic() {
        "panicked"
    } else {
        "was cancelled"
    };
    tracing::error!("the {what} job {how}");
    HttpError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        codes::INTERNAL_ERROR,
        format!("the {what} job failed"),
    )
}

/// An error answer with the `code` of the route and the `status` and `text`
/// of an extractor's rejection.
pub(crate) fn rejected(code: &'static str, status: StatusCode, text: String) -> HttpError {
    HttpError::new(status, code, text)
}

/// A request part that axum could not read (a path, a query, a JSON body):
/// the answer keeps axum's status and text, and gets the `code` of the route.
pub(crate) trait Rejected {
    fn reject(self, code: &'static str) -> HttpError;
}

macro_rules! rejected_by_axum {
    ($($rejection:ty),+) => {
        $(impl Rejected for $rejection {
            fn reject(self, code: &'static str) -> HttpError {
                rejected(code, self.status(), self.body_text())
            }
        })+
    };
}

rejected_by_axum!(JsonRejection, PathRejection, QueryRejection);

/// `global.toml` cannot be read or written: the request was fine, the file or
/// the disk is not.
pub(crate) fn global_error(err: &ConfigError) -> HttpError {
    tracing::warn!(code = err.code(), error = %err, "global.toml");
    HttpError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        err.code(),
        err.to_string(),
    )
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::{Arc, Mutex};

    use super::*;
    use axum::Json;
    use axum::extract::Path;
    use axum::extract::{FromRequest, FromRequestParts};
    use axum::http::Request;

    #[tokio::test]
    async fn a_job_gives_its_own_answer_or_its_error() {
        let ok = blocking("test", || Ok(7)).await;
        assert_eq!(ok.unwrap(), 7);
        let err = blocking::<(), _>("test", || {
            Err(HttpError::new(StatusCode::CONFLICT, "busy", "no"))
        })
        .await
        .unwrap_err();
        assert_eq!((err.status, err.code), (StatusCode::CONFLICT, "busy"));
    }

    #[tokio::test]
    async fn a_job_that_panics_is_an_internal_error_named_after_it() {
        let err = blocking::<(), _>("sites", || panic!("on purpose"))
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.code, codes::INTERNAL_ERROR);
        assert_eq!(err.message, "the sites job failed");
    }

    /// A writer that keeps every log line in memory, for the tests below.
    /// The panic's own hook writes to stderr, which this never sees.
    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<String>>);

    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(bytes));
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Reads the log while the subscriber of `look` is in place.
    async fn logged(look: impl Future<Output = ()>) -> String {
        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        look.await;
        std::mem::take(&mut *capture.0.lock().unwrap())
    }

    /// The log line of a panicked job says so without its panic's message:
    /// that message may quote a value (a hex token, a cell), and the text of
    /// a `JoinError` would carry it past the filter of `panic_log`.
    #[tokio::test]
    async fn a_panicking_jobs_line_holds_no_panic_message() {
        let log = logged(async {
            let secret = "decafbad".repeat(16);
            let err = blocking::<(), _>("db query", move || {
                panic!("the value was {secret}");
            })
            .await
            .unwrap_err();
            assert_eq!(err.code, codes::INTERNAL_ERROR);
        })
        .await;
        assert!(log.contains("the db query job panicked"), "{log}");
        assert!(!log.contains("decafbad"), "{log}");
    }

    #[tokio::test]
    async fn a_cancelled_jobs_line_says_so() {
        let log = logged(async {
            let handle = tokio::spawn(std::future::pending::<()>());
            handle.abort();
            let err = handle.await.unwrap_err();
            let http = job_failed("test", &err);
            assert_eq!(http.code, codes::INTERNAL_ERROR);
        })
        .await;
        assert!(log.contains("the test job was cancelled"), "{log}");
    }

    #[tokio::test]
    async fn a_rejection_keeps_the_status_and_text_of_axum_and_the_code_of_the_route() {
        let request = Request::builder()
            .header("content-type", "application/json")
            .body(axum::body::Body::from("{"))
            .unwrap();
        let rejection = Json::<serde_json::Value>::from_request(request, &())
            .await
            .unwrap_err();
        let (status, text) = (rejection.status(), rejection.body_text());
        let err = rejection.reject(codes::INVALID_BODY);
        assert_eq!(
            (err.status, err.code, err.message),
            (status, codes::INVALID_BODY, text)
        );

        let (mut parts, ()) = Request::new(()).into_parts();
        let rejection = Path::<String>::from_request_parts(&mut parts, &())
            .await
            .unwrap_err();
        let status = rejection.status();
        let err = rejection.reject(codes::INVALID_PATH);
        assert_eq!((err.status, err.code), (status, codes::INVALID_PATH));
    }

    #[test]
    fn a_config_failure_is_a_500_with_the_code_of_the_error() {
        let err = global_error(&ConfigError::Invalid {
            path: "global.toml".into(),
            message: "bad".into(),
        });
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.code, codes::CONFIG_INVALID);
    }
}
