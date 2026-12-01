//! One tokio task per managed process (architecture.md section 5).
//!
//! The task owns the `Child`: it starts the process, reads its output, waits
//! for it to exit, restarts it after a failure, and stops it when its
//! `CancellationToken` is cancelled. Like Supervisor running `queue:work` for
//! Laravel, but inside the daemon.

mod group;
mod log;
mod stop;
mod supervise;

#[cfg(test)]
mod tests;

pub use self::log::LogFile;
pub use self::supervise::CLEAN_RUN_MIN;

use marsa_core::types::ServiceId;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use marsa_core::services::{LogBuffer, ProgramNotAbsolute, ServiceSpec, StopAction, StopMethod};
use marsa_core::types::{Event, LogLine, LogStream, ServiceState, ServiceStatus};
use tokio::sync::broadcast;
use tokio::task::{JoinError, JoinHandle};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use self::log::{ServiceLog, open_log};
use self::supervise::supervise;

/// How long to wait for the last output after an exit. A grandchild that keeps
/// a pipe open must not block a restart: its reader keeps draining anyway.
const DRAIN_WAIT: Duration = Duration::from_secs(1);

/// The failure code of a run that exited by itself, with no stop request.
pub const EXITED: &str = "exited";

/// The size at which a log file moves to `<name>.1`: 10 MiB.
pub const LOG_FILE_LIMIT: u64 = 10 * 1024 * 1024;

/// What a stop needs besides the waits of its method and the limits of its
/// requests: a `/bin/kill` per step (milliseconds, but up to 2 s each if one
/// hangs: 4 s for the two of PostgreSQL), the kill, and up to `DRAIN_WAIT`
/// (1 s) for the last lines, of the server and of a stop program.
pub const STOP_MARGIN: Duration = Duration::from_secs(5);

/// The most a shutdown waits for one process, whatever its stop method says,
/// so a stop method added later cannot hold the shutdown for long.
pub const STOP_LIMIT_MAX: Duration = Duration::from_secs(60);

/// The state and recent output of one service.
#[derive(Debug)]
pub struct ServiceRuntime {
    pub status: ServiceStatus,
    pub logs: LogBuffer,
    /// A run is `Starting`, not `Running`, until [`ServiceRuntime::set_ready`]:
    /// for a program that takes no clients for a while after its start.
    pub(crate) awaits_ready: bool,
}

impl ServiceRuntime {
    /// A service that has not run yet: `Stopped`, with no lines.
    pub fn new(id: ServiceId) -> Self {
        Self {
            status: ServiceStatus {
                id,
                state: ServiceState::Stopped,
                pid: None,
                restarts: 0,
                since_ms: None,
            },
            logs: LogBuffer::new(id),
            awaits_ready: false,
        }
    }

    /// [`ServiceRuntime::new`] for a service whose owner checks when it is
    /// ready.
    pub(crate) fn awaiting_ready(id: ServiceId) -> Self {
        Self {
            awaits_ready: true,
            ..Self::new(id)
        }
    }
}

/// What the daemon keeps per service. Dropping it does not stop the process:
/// call [`ServiceHandle::stop`].
#[derive(Debug)]
pub struct ServiceHandle {
    pub cancel: CancellationToken,
    /// Ends after a stop, or when the restarts run out.
    pub task: JoinHandle<()>,
    /// Short reads only: never hold the lock across `.await`.
    pub runtime: Arc<Mutex<ServiceRuntime>>,
    /// How long a stop may take: [`stop_limit`] of the spec's stop method. A
    /// shutdown waits at least this long before it aborts the task
    /// (`Daemon::stop_procs`), so PostgreSQL gets its SIGQUIT.
    pub stop_limit: Duration,
}

impl ServiceHandle {
    pub fn status(&self) -> ServiceStatus {
        lock(&self.runtime).status.clone()
    }

    pub fn recent_logs(&self) -> Vec<LogLine> {
        lock(&self.runtime).logs.recent()
    }

    /// Stops the process by its spec's `stop` method, and waits for its task.
    ///
    /// # Errors
    ///
    /// The task panicked. The process is killed anyway (`kill_on_drop`).
    pub async fn stop(self) -> Result<(), JoinError> {
        self.cancel.cancel();
        self.task.await
    }
}

/// How long a stop by `method` may take: the waits of its steps plus
/// [`STOP_MARGIN`], at most [`STOP_LIMIT_MAX`].
pub fn stop_limit(method: &StopMethod) -> Duration {
    let limit = method.total_wait().saturating_add(STOP_MARGIN);
    limit.min(STOP_LIMIT_MAX)
}

/// Starts managed processes.
pub struct Supervisor;

impl Supervisor {
    /// Starts the task that runs `spec`. Call it inside a tokio runtime.
    ///
    /// Each state change is sent on `events` as `Event::ServiceChanged`, and
    /// each output line as `Event::Log`. Lines also go to `<logs_dir>/<id>.log`.
    ///
    /// # Errors
    ///
    /// `program_not_absolute`: `marsad` never searches `PATH`.
    pub fn spawn(
        spec: ServiceSpec,
        events: broadcast::Sender<Event>,
        logs_dir: &Path,
    ) -> Result<ServiceHandle, ProgramNotAbsolute> {
        let runtime = Arc::new(Mutex::new(ServiceRuntime::new(spec.id)));
        Self::spawn_on(spec, events, logs_dir, runtime)
    }

    /// Like [`Supervisor::spawn`], on the runtime of an earlier run of the
    /// same service: its lines stay, and `seq` goes on from them, so a client
    /// never sees `seq` go back. The earlier task must have ended.
    ///
    /// # Errors
    ///
    /// `program_not_absolute`: `marsad` never searches `PATH`.
    pub fn spawn_on(
        spec: ServiceSpec,
        events: broadcast::Sender<Event>,
        logs_dir: &Path,
        runtime: Arc<Mutex<ServiceRuntime>>,
    ) -> Result<ServiceHandle, ProgramNotAbsolute> {
        if !spec.program.is_absolute() {
            return Err(ProgramNotAbsolute(spec.program));
        }
        // A stop program is looked up like the server: never in `PATH` or
        // the working folder, which Windows would search for a bare name.
        let relative = spec.stop.steps.iter().find_map(|step| match &step.action {
            StopAction::Run(command) if !command.program.is_absolute() => {
                Some(command.program.clone())
            }
            _ => None,
        });
        if let Some(program) = relative {
            return Err(ProgramNotAbsolute(program));
        }
        lock(&runtime).status = status(spec.id, ServiceState::Starting, None, 0);
        let shared = Shared {
            id: spec.id,
            runtime: Arc::clone(&runtime),
            events,
            log: Arc::new(Mutex::new(open_log(spec.id, logs_dir))),
        };
        let stop_limit = group::stop_limit(&spec);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(supervise(spec, shared, cancel.clone()));
        Ok(ServiceHandle {
            cancel,
            task,
            runtime,
            stop_limit,
        })
    }
}

/// What the task and its two pipe readers share.
#[derive(Clone)]
struct Shared {
    id: ServiceId,
    runtime: Arc<Mutex<ServiceRuntime>>,
    events: broadcast::Sender<Event>,
    /// `logs/<id>.log`, shared by both readers so one writer moves it to
    /// `.1`. `None` if it cannot be opened: lines still reach the buffer and
    /// the events.
    log: Arc<Mutex<Option<ServiceLog>>>,
}

impl Shared {
    fn set_state(&self, state: ServiceState, pid: Option<u32>, restarts: u32) {
        let mut runtime = lock(&self.runtime);
        runtime.status = status(self.id, state, pid, restarts);
        // Sent under the lock, so events come in the order of the changes.
        // An error only means that nobody listens right now.
        let _ = self
            .events
            .send(Event::ServiceChanged(runtime.status.clone()));
    }

    fn record(&self, stream: LogStream, text: &str) -> LogLine {
        let mut runtime = lock(&self.runtime);
        let line = runtime.logs.push(stream, text, now_ms());
        // Under the lock, so events come in `seq` order.
        let _ = self.events.send(Event::Log(line.clone()));
        line
    }

    /// A line of the daemon's own, in the recent lines and the log file.
    fn note(&self, text: &str) {
        let line = self.record(LogStream::Stderr, text);
        self.write_log(&line.text);
    }

    /// Appends one line to the log file. A short synchronous write, like the
    /// `tracing` writer of `marsad.log`. After an error the next line tries
    /// again: a failed move to `.1` can be brief, for example while a virus
    /// scanner holds the file on Windows.
    fn write_log(&self, text: &str) {
        let mut log = lock(&self.log);
        let Some(log) = log.as_mut() else {
            return;
        };
        match log.file.write_all(format!("{text}\n").as_bytes()) {
            Ok(()) => log.failing = false,
            Err(err) => {
                if !log.failing {
                    warn!(service = %self.id, %err, "cannot write the log file");
                }
                log.failing = true;
            }
        }
    }
}

fn status(id: ServiceId, state: ServiceState, pid: Option<u32>, restarts: u32) -> ServiceStatus {
    ServiceStatus {
        id,
        state,
        pid,
        restarts,
        since_ms: Some(now_ms()),
    }
}

/// A poisoned lock still holds whole values: every write replaces a field or
/// appends a line.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn now_ms() -> u64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}
