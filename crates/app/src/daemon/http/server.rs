//! Start-up and shutdown: lock file, bind, `run/daemon.json`, serve.
//! The DNS server for `.test` starts and stops with it, and so
//! does the parked folder watcher. An installed Caddy starts
//! with it too, and so does PostgreSQL when it is on.

use marsa_core::codes;
use marsa_core::data_dir::DataDir;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use axum::Router;
use marsa_core::databases::ServerKind;
use marsa_core::installer::uninstall::clean_retired;
use marsa_core::platform::daemon_file::{self, DaemonFile, Token};
use marsa_core::platform::low_ports;
use marsa_core::platform::process;
use marsa_core::platform::signals::shutdown_signal;
use marsa_core::platform::spawn::sibling_program;
use marsa_core::runtimes::RuntimesDir;
use marsa_core::types::{Event, ServiceAction};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::auth::AuthConfig;
use super::routes as api;
use crate::daemon::autostart::Autostart;
use crate::daemon::dumps;
use crate::daemon::services::caddy;
use crate::daemon::services::databases;
use crate::daemon::services::databases::client_shims::ClientShims;
use crate::daemon::services::dns;
use crate::daemon::sites;
use crate::daemon::state::Daemon;

/// How long shutdown waits for the managed processes to stop, at least. A
/// process whose stop method takes longer gets that time
/// (`ServiceHandle::stop_limit`): PostgreSQL's SIGINT and SIGQUIT take up to
/// 20 s, and a kill at 10 s would skip the SIGQUIT.
const PROCS_LIMIT: Duration = Duration::from_secs(10);
/// How long shutdown then waits for open connections to finish.
const DRAIN_LIMIT: Duration = Duration::from_secs(5);
/// How long shutdown waits for the parked folder watcher.
const WATCH_STOP_LIMIT: Duration = Duration::from_secs(2);
/// How long shutdown waits for the start of Caddy, and that of PostgreSQL,
/// with the daemon. Each ends at once at the shutdown token.
const LAUNCH_STOP_LIMIT: Duration = Duration::from_secs(2);
/// How long a busy `run/daemon.lock` is tried again before giving up. A
/// client probes it with a short shared lock every 50 ms; a probe must not
/// make a starting daemon exit.
const LOCK_RETRY_LIMIT: Duration = Duration::from_millis(300);
const LOCK_RETRY_EVERY: Duration = Duration::from_millis(20);

/// Another `marsad` holds `run/daemon.lock` for this data folder.
#[derive(Debug)]
pub struct AlreadyRunning {
    pub lock: PathBuf,
}

impl AlreadyRunning {
    /// Stable error name.
    pub fn code(&self) -> &'static str {
        codes::DAEMON_ALREADY_RUNNING
    }
}

impl fmt::Display for AlreadyRunning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "another marsad holds {}", self.lock.display())
    }
}

impl std::error::Error for AlreadyRunning {}

/// Runs the daemon on `data_dir` until a stop request, then stops cleanly:
/// `shutting_down` to every reader, the processes stopped, the server
/// stopped, the DNS server stopped, `run/daemon.json` deleted, the lock
/// released.
///
/// The DNS server answers on `127.0.0.1:dns_port`.
///
/// # Errors
///
/// [`AlreadyRunning`] if another daemon holds the lock. Any other error if the
/// lock, the port, or `run/daemon.json` cannot be set up.
pub async fn run(data_dir: PathBuf, dns_port: u16) -> anyhow::Result<()> {
    let run_dir = DataDir::new(&data_dir).run();
    let lock = lock_instance(&run_dir).await?;
    // Who started this daemon, for the log only: a daemon left
    // from an earlier login session is easier to trace. Asked now, while
    // that process still waits for this one to answer, and alongside the
    // rest of the start-up. It never stops the start.
    let parent = tokio::spawn(process::parent_process());
    // A file left by a crash goes as soon as this daemon owns the lock, so no
    // client reads its stale port and token.
    if let Err(err) = daemon_file::remove_daemon_file(&run_dir) {
        tracing::warn!(code = err.code(), error = %err, "cannot delete an old daemon.json");
    }
    // What an uninstall that stopped half way left. Before the
    // API serves, so no new uninstall runs meanwhile.
    let runtimes = RuntimesDir::in_dir(&data_dir);
    if let Err(err) = tokio::task::spawn_blocking(move || clean_retired(&runtimes)).await {
        tracing::warn!(error = %err, "the cleanup of unfinished uninstalls failed");
    }
    // A Homebrew install has no `bin/marsa-shim` in the data folder: it is
    // copied there from next to this program, with the tool shims. And an
    // update of Marsa replaced `bin/marsa-shim` and linked only its own
    // names again, so the clients of the installed servers (`psql`) still
    // run the old build: they are made again. Before the API serves, so no
    // install or uninstall syncs meanwhile.
    let shims = ClientShims::new(&data_dir);
    let source = sibling_program("marsa-shim");
    let synced = tokio::task::spawn_blocking(move || {
        match source {
            Ok(source) => {
                shims.adopt(&source);
            }
            Err(err) => {
                tracing::warn!(error = %err, "cannot find this program, so not its marsa-shim")
            }
        }
        shims.sync_all()
    });
    if let Err(err) = synced.await {
        tracing::warn!(error = %err, "the check of the client shims failed");
    }
    // Before `daemon.json` exists, so a client that found the daemon can
    // already stop it with a signal.
    let signal = shutdown_signal();

    // Loopback only, never `0.0.0.0` or `::` (AGENTS.md section 6).
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .context("cannot bind 127.0.0.1")?;
    let port = listener.local_addr().context("no local address")?.port();

    let file = DaemonFile {
        pid: std::process::id(),
        port,
        token: Token::generate()?,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    daemon_file::write_daemon_file(&run_dir, &file)?;
    let parent = parent.await.ok().flatten();
    let parent_pid = parent.as_ref().map(|parent| parent.pid);
    let parent_name = parent.as_ref().and_then(|parent| parent.name.as_deref());
    // A field that is `None` is left out of the line. `marsa doctor` looks
    // for this message, and its test for `"marsad started");` here.
    tracing::info!(port, pid = file.pid, version = %file.app_version, parent_pid, parent_name,
        "marsad started");
    let auth = AuthConfig::new(Arc::new(file.token), port);

    let mut daemon = Daemon::new(data_dir);
    // The user's own folder for the login file, only in the real daemon.
    daemon.set_autostart(Autostart::this_user());
    // The real system's answer, only in the real daemon.
    daemon.caddy_mut().low_ports = low_ports::low_ports_allowed;
    // The DNS server on macOS and Linux.
    daemon.set_dns(dns::DnsService::for_daemon(dns_port));
    let daemon = Arc::new(daemon);
    // The dump server (ADR 0027): a port that another program holds is the
    // status `port_in_use`, and `dump()` stays in the page. Before the sites
    // sync, so Caddy's first config already has its address.
    dumps::start_at_launch(&daemon).await;
    let dumps_follow = dumps::caddy::follow(&daemon);
    // The first site list, so the first client gets it at once. A broken
    // sites.toml is logged; the routes report it again with its code.
    if let Err(err) = daemon.rebuild_sites().await {
        tracing::warn!(code = err.code(), error = %err, "cannot build the site list");
    }
    // From here on, PHP pools and Caddy's config follow the sites.
    let sync = sites::sync::start(&daemon);
    // An installed Caddy starts in the background. After the
    // sync task subscribed, so Caddy's `Running` asks it for a pass. A
    // failure is only a warning and Caddy's status: the daemon runs on.
    let launch = caddy::start_at_launch(&daemon);
    // Each database server whose table says `enabled = true` (ADR 0023),
    // the same way.
    let servers: Vec<_> = ServerKind::ALL
        .into_iter()
        .map(|kind| databases::start_at_launch(&daemon, kind))
        .collect();
    // After the first build, so it starts from its parked folders. It stops
    // when `daemon.shutdown` is cancelled.
    let watcher = sites::watch::start(&daemon);
    // After the API listener. It stops when `daemon.shutdown` is cancelled. A
    // port in use is a failed `dns` service: the daemon runs on without it.
    daemon
        .dns()
        .run(daemon.events(), daemon.shutdown(), ServiceAction::Start)
        .await;
    let app = api::router(daemon.clone(), auth);
    let result = serve(listener, app, Arc::clone(&daemon), signal).await;
    // The watcher first: it is what asks the sync task for passes.
    if let Some(watcher) = watcher {
        watcher.stop(WATCH_STOP_LIMIT).await;
    }
    sync.stop().await;
    launch.wait(LAUNCH_STOP_LIMIT).await;
    for server in servers {
        server.wait(LAUNCH_STOP_LIMIT).await;
    }
    // A pool, a Caddy, or a PostgreSQL that one of these tasks put in `procs`
    // after the shutdown's own sweep: `add_proc` told it to stop, and this
    // waits for it. The map is empty otherwise, and this returns at once.
    daemon.stop_procs(PROCS_LIMIT).await;
    // Before the lock goes, so the next daemon finds the ports free.
    let _ = dumps_follow.await;
    daemon.dumps().shutdown(dumps::STOP_LIMIT).await;
    daemon.dns().shutdown(dns::STOP_LIMIT).await;

    // The file goes before the lock, so a daemon that takes the lock next
    // never finds our file.
    if let Err(err) = daemon_file::remove_daemon_file(&run_dir) {
        tracing::warn!(code = err.code(), error = %err, "cannot delete daemon.json");
    }
    // Released before the close: Windows may release a lock some time after
    // the handle closes.
    if let Err(err) = lock.unlock() {
        tracing::warn!(error = %err, "cannot unlock daemon.lock");
    }
    drop(lock);
    tracing::info!("marsad stopped");
    result
}

/// Takes `run_dir/daemon.lock` for this process, or fails with
/// [`AlreadyRunning`] if the lock stays busy for [`LOCK_RETRY_LIMIT`]. The OS
/// drops the lock if the process dies.
async fn lock_instance(run_dir: &Path) -> anyhow::Result<File> {
    // `write_daemon_file` closes the folder to other users right after.
    fs::create_dir_all(run_dir).with_context(|| format!("cannot create {}", run_dir.display()))?;
    let path = run_dir.join("daemon.lock");
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if started.elapsed() < LOCK_RETRY_LIMIT => {
                tokio::time::sleep(LOCK_RETRY_EVERY).await;
            }
            Err(TryLockError::WouldBlock) => return Err(AlreadyRunning { lock: path }.into()),
            Err(TryLockError::Error(err)) => {
                let context = format!("cannot lock {}", path.display());
                return Err(anyhow::Error::new(err).context(context));
            }
        }
    }
}

/// Serves until `POST /v1/shutdown` or `signal`, then stops in order.
async fn serve(
    listener: TcpListener,
    app: Router,
    daemon: Arc<Daemon>,
    signal: impl Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let stopped = CancellationToken::new();
    let stop = {
        let stopped = stopped.clone();
        async move {
            tokio::select! {
                () = daemon.shutdown().cancelled() => {}
                () = signal => daemon.shutdown().cancel(),
            }
            // `/v1/events` streams end after this event, so their
            // connections can close.
            daemon.publish(Event::ShuttingDown);
            daemon.stop_procs(PROCS_LIMIT).await;
            // Now the server stops taking connections and waits for the open ones.
            stopped.cancel();
        }
    };
    let server = axum::serve(listener, app).with_graceful_shutdown(stop);
    let drain_limit = async {
        stopped.cancelled().await;
        tokio::time::sleep(DRAIN_LIMIT).await;
    };
    tokio::select! {
        result = server.into_future() => result.context("the API server failed"),
        () = drain_limit => {
            tracing::warn!(limit = ?DRAIN_LIMIT, "connections still open; closing them");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(run_dir: &Path) -> File {
        let probe = File::open(run_dir.join("daemon.lock")).unwrap();
        probe.try_lock_shared().unwrap();
        probe
    }

    #[tokio::test]
    async fn a_short_shared_probe_does_not_stop_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock_instance(dir.path()).await.unwrap();
        first.unlock().unwrap();
        drop(first);

        // A client's probe, released 100 ms later.
        let probe = probe(dir.path());
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            probe.unlock().unwrap();
        });
        let started = Instant::now();
        let lock = lock_instance(dir.path()).await;
        release.await.unwrap();
        assert!(lock.is_ok(), "{lock:?}");
        // It waited for the probe, and did not give up.
        assert!(started.elapsed() >= Duration::from_millis(100));
    }

    #[tokio::test]
    async fn a_lock_held_longer_is_already_running() {
        let dir = tempfile::tempdir().unwrap();
        let _held = lock_instance(dir.path()).await.unwrap();
        let started = Instant::now();
        let err = lock_instance(dir.path()).await.unwrap_err();
        assert!(started.elapsed() >= LOCK_RETRY_LIMIT);
        assert!(err.downcast_ref::<AlreadyRunning>().is_some(), "{err:#}");
    }
}
