//! The restart loop and one run of the process: how the supervisor watches
//! the `Child` it started, restarts it after a failure, and ends it on a stop
//! request.

use marsa_core::codes;
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

use marsa_core::platform::process;
use marsa_core::services::{RestartPolicy, ServiceSpec, restart_delay};
use marsa_core::types::{LogStream, ServiceState};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use super::log::read_lines;
use super::stop::stop;
use super::{DRAIN_WAIT, EXITED, Shared, lock};

/// A run this long counts as healthy: the restart count starts again from 0,
/// so failures days apart do not use up the retries.
const STABLE_RUN: Duration = Duration::from_secs(60);

/// Under [`RestartPolicy::Always`], a clean exit after a run this long is
/// not counted: `queue:restart` after a deploy, or `--max-time`. A shorter
/// one counts as a failure, so a program that exits 0 at once ends `Failed`
/// instead of starting again each second without end.
pub const CLEAN_RUN_MIN: Duration = Duration::from_secs(5);

/// How one run of the process ended.
enum Exit {
    Stopped,
    /// By itself; `None` when the wait failed.
    Exited(Option<ExitStatus>),
}

/// Runs the process again and again, until a stop request or the end of the
/// restart policy's retries.
pub(super) async fn supervise(spec: ServiceSpec, shared: Shared, cancel: CancellationToken) {
    let mut restarts = 0;
    loop {
        shared.set_state(ServiceState::Starting, None, restarts);
        let started = Instant::now();
        // The code of the failure, and how the run ended in words.
        let (code, how) = match command(&spec).spawn() {
            Ok(child) => match run(child, &spec, &shared, &cancel, restarts).await {
                Exit::Stopped => break,
                Exit::Exited(status) => {
                    let ran = started.elapsed();
                    if ran >= STABLE_RUN {
                        restarts = 0;
                    }
                    let clean = status.is_some_and(|status| status.success());
                    if let RestartPolicy::Always { initial, .. } = spec.restart
                        && clean
                        && ran >= CLEAN_RUN_MIN
                    {
                        shared.note(&format!(
                            "marsad: exited cleanly, starting again in {}",
                            seconds(initial)
                        ));
                        tokio::select! {
                            () = tokio::time::sleep(initial) => continue,
                            () = cancel.cancelled() => break,
                        }
                    }
                    let how = status.map_or("exited".to_owned(), |status| status.to_string());
                    (EXITED, how)
                }
            },
            Err(err) => {
                warn!(service = %spec.id, %err, "cannot start");
                (codes::SPAWN_FAILED, "could not start".to_owned())
            }
        };
        let delay = restart_delay(spec.restart, restarts);
        // A worker whose restarts ran out says so: its log says why.
        let code = match delay {
            None if spec.id.is_worker() && code == EXITED => codes::WORKER_FAILED,
            _ => code,
        };
        let failed = ServiceState::Failed { code: code.into() };
        shared.set_state(failed, None, restarts);
        let Some(delay) = delay else {
            return;
        };
        if matches!(spec.restart, RestartPolicy::Always { .. }) {
            shared.note(&format!(
                "marsad: {how}, starting again in {}",
                seconds(delay)
            ));
        }
        tokio::select! {
            () = tokio::time::sleep(delay) => restarts += 1,
            () = cancel.cancelled() => break,
        }
    }
    shared.set_state(ServiceState::Stopped, None, restarts);
}

/// Runs the process once: until it exits, or until a stop request.
async fn run(
    mut child: Child,
    spec: &ServiceSpec,
    shared: &Shared,
    cancel: &CancellationToken,
    restarts: u32,
) -> Exit {
    let pid = child.id();
    let out = child
        .stdout
        .take()
        .map(|p| read_lines(p, LogStream::Stdout, shared));
    let err = child
        .stderr
        .take()
        .map(|p| read_lines(p, LogStream::Stderr, shared));
    info!(service = %spec.id, pid, "started");
    let state = if lock(&shared.runtime).awaits_ready {
        ServiceState::Starting
    } else {
        ServiceState::Running
    };
    shared.set_state(state, pid, restarts);
    let exit = tokio::select! {
        result = child.wait() => {
            match result {
                Ok(status) => {
                    warn!(service = %spec.id, %status, "exited");
                    Exit::Exited(Some(status))
                }
                Err(err) => {
                    warn!(service = %spec.id, %err, "cannot wait for the process");
                    Exit::Exited(None)
                }
            }
        }
        () = cancel.cancelled() => {
            shared.set_state(ServiceState::Stopping, pid, restarts);
            stop(&mut child, spec, shared).await;
            info!(service = %spec.id, "stopped");
            Exit::Stopped
        }
    };
    // The last lines come before the next state change.
    let drained = async {
        for reader in [out, err].into_iter().flatten() {
            let _ = reader.await;
        }
    };
    let _ = tokio::time::timeout(DRAIN_WAIT, drained).await;
    exit
}

fn command(spec: &ServiceSpec) -> Command {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .envs(&spec.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // ADR 0009: a panic or a return from `main` kills the child too.
        .kill_on_drop(true);
    // Only where asked: a Ctrl+C in `marsad`'s terminal must reach the rest.
    if spec.own_group {
        process::own_group(&mut cmd);
    }
    for name in &spec.env_remove {
        cmd.env_remove(name);
    }
    if let Some(cwd) = &spec.cwd {
        cmd.current_dir(cwd);
    }
    process::hide_console_window(&mut cmd);
    cmd
}

/// `4s`, or `500ms` under a second, for the notes in a worker's log.
fn seconds(wait: Duration) -> String {
    if wait >= Duration::from_secs(1) {
        format!("{}s", wait.as_secs())
    } else {
        format!("{}ms", wait.as_millis())
    }
}
