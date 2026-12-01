//! How a stop reaches the process: the steps of its spec's `stop` method,
//! each with its wait, then the kill after the last step.

use std::io;
use std::net::Ipv4Addr;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use marsa_core::platform::process;
use marsa_core::services::{STOP_COMMAND_GRACE, ServiceSpec, StopAction, StopCommand, TcpRequest};
use marsa_core::types::{LogStream, ServiceId};
use tokio::io::{AsyncReadExt, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tracing::warn;

use super::group::{self, Group};
use super::log::read_lines;
use super::{DRAIN_WAIT, Shared};

/// Follows `spec.stop`: each step asks the process to stop, then waits up to
/// its limit for the exit. A step whose asking fails goes on to the next at
/// once. After the last step, a kill (`TerminateProcess` on Windows).
/// Windows sends no signals, so there a signal step is skipped.
///
/// With `own_group`, each signal and the kill go to the child's whole group
/// ([`Group`]), and what is left of it once the child has exited gets the
/// rest of that step's wait, then SIGKILL.
pub(super) async fn stop(child: &mut Child, spec: &ServiceSpec, shared: &Shared) {
    let group = child
        .id()
        .filter(|_| spec.own_group)
        .map(|pid| Group::led_by(pid, spec.id));
    // A `Send` step goes to the port that was fixed at the spawn. Another
    // program could take it in the instant between our child's start and its
    // bind; the check before the start and the readiness probe make that
    // narrow, and only the fixed request of the stop could reach it.
    for step in &spec.stop.steps {
        // `None` once the exit is collected: the pid may be another
        // process's by then.
        let Some(pid) = child.id() else {
            break;
        };
        let deadline = tokio::time::Instant::now() + step.wait;
        let stopped = match &step.action {
            StopAction::Signal(signal) => match group::signal_child(pid, group, *signal).await {
                Ok(()) => Asked::Yes(tokio::time::timeout(step.wait, child.wait()).await.is_ok()),
                // Windows: no signals. The next step comes, then the kill.
                Err(err) if err.kind() == io::ErrorKind::Unsupported => Asked::No,
                Err(err) => {
                    warn!(service = %spec.id, %err, "{} failed", signal.name());
                    Asked::No
                }
            },
            StopAction::Send(request) => ask(child, request, step.wait, spec.id).await,
            StopAction::Run(command) => run_command(child, command, step.wait, shared).await,
        };
        match stopped {
            Asked::Yes(true) => {
                if let Some(group) = group {
                    group.end_after_leader(deadline).await;
                }
                return;
            }
            Asked::Yes(false) => {
                let name = step.action.name();
                warn!(service = %spec.id, wait = ?step.wait, "still running after {name}");
            }
            Asked::No => {}
        }
    }
    // The group first, while the child is not yet waited for: `kill` waits.
    if let (Some(group), Some(_)) = (group, child.id()) {
        group.kill_with_leader().await;
    }
    if let Err(err) = child.kill().await {
        warn!(service = %spec.id, %err, "cannot kill the process");
    }
    if let Some(group) = group {
        group.end_after_kill().await;
    }
}

/// Whether a step reached the process, and if so whether it exited within
/// the step's wait.
enum Asked {
    Yes(bool),
    No,
}

/// Sends `request` ([`send_request`]), then waits up to `wait` for the
/// exit. A reply ends the wait early: the server refused (Valkey answers
/// `-ERR Errors trying to SHUTDOWN` when it cannot save), so the next step
/// need not wait for an exit that will not come. A closed connection is the
/// server on its way out, and the wait goes on. The connection stays open
/// until the step ends, so the server reads the request to its end.
async fn ask(child: &mut Child, request: &TcpRequest, wait: Duration, id: ServiceId) -> Asked {
    let name = request.name;
    let mut stream = match send_request(request).await {
        Ok(stream) => stream,
        Err(err) => {
            warn!(service = %id, %err, port = request.port, "{name} could not be sent");
            return Asked::No;
        }
    };
    tokio::select! {
        exited = tokio::time::timeout(wait, child.wait()) => Asked::Yes(exited.is_ok()),
        reply = refusal(&mut stream) => {
            warn!(service = %id, ?reply, "{name} was refused");
            Asked::No
        }
    }
}

/// Connects to `127.0.0.1:<port>` and writes the request's bytes, each
/// within the request's limit. Only loopback: [`TcpRequest`] has no host.
async fn send_request(request: &TcpRequest) -> io::Result<TcpStream> {
    let limit = request.limit;
    let timed_out = |what: &str| {
        let text = format!("the {what} took longer than {} ms", limit.as_millis());
        io::Error::new(io::ErrorKind::TimedOut, text)
    };
    let address = (Ipv4Addr::LOCALHOST, request.port);
    let mut stream = tokio::time::timeout(limit, TcpStream::connect(address))
        .await
        .map_err(|_| timed_out("connect"))??;
    tokio::time::timeout(limit, stream.write_all(&request.bytes))
        .await
        .map_err(|_| timed_out("write"))??;
    Ok(stream)
}

/// The first bytes the server sends back, as text, for the log. Never ends
/// when the server closes the connection or it breaks: that is the server
/// stopping, and the caller waits for its exit instead.
async fn refusal(stream: &mut TcpStream) -> String {
    let mut reply = [0_u8; 256];
    match stream.read(&mut reply).await {
        Ok(read) if read > 0 => {
            let text = String::from_utf8_lossy(&reply[..read]);
            text.trim_end().to_owned()
        }
        _ => std::future::pending().await,
    }
}

/// Runs `command` ([`StopCommand`]) and waits up to `wait`, from its start,
/// for the server's exit. What the program prints goes to the service's log,
/// and so do the daemon's own lines about it, so `marsa logs <id>` says why
/// a server was ended. Once the server has exited, the program gets
/// [`STOP_COMMAND_GRACE`] for its last lines; one that still runs then, or
/// at the end of the wait, is killed (`kill_on_drop`).
async fn run_command(
    child: &mut Child,
    command: &StopCommand,
    wait: Duration,
    shared: &Shared,
) -> Asked {
    let name = command.name;
    let deadline = tokio::time::Instant::now() + wait;
    let mut cmd = Command::new(&command.program);
    cmd.args(&command.args)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Not the daemon's environment: the program is only asked to stop a
    // server.
    process::keep_start_variable(&mut cmd);
    process::hide_console_window(&mut cmd);
    shared.note(&format!("marsad: asking {} to stop with {name}", shared.id));
    let mut program = match cmd.spawn() {
        Ok(program) => program,
        Err(err) => {
            warn!(service = %shared.id, %err, "{name} could not be started");
            shared.note(&format!("marsad: {name} could not be started: {err}"));
            return Asked::No;
        }
    };
    let readers = [
        program
            .stdout
            .take()
            .map(|pipe| read_lines(pipe, LogStream::Stdout, shared)),
        program
            .stderr
            .take()
            .map(|pipe| read_lines(pipe, LogStream::Stderr, shared)),
    ];
    let mut ended = false;
    let exited = loop {
        tokio::select! {
            status = program.wait(), if !ended => {
                ended = true;
                report(command, shared, &status);
            }
            _ = child.wait() => break true,
            () = tokio::time::sleep_until(deadline) => break false,
        }
    };
    if exited
        && !ended
        && let Ok(status) = tokio::time::timeout(STOP_COMMAND_GRACE, program.wait()).await
    {
        report(command, shared, &status);
    }
    if !exited {
        let secs = wait.as_secs_f32();
        shared.note(&format!(
            "marsad: {} still runs {secs} s after {name}",
            shared.id
        ));
    }
    // Killed here if it still runs; its pipes close with it.
    drop(program);
    let drained = async {
        for reader in readers.into_iter().flatten() {
            let _ = reader.await;
        }
    };
    let _ = tokio::time::timeout(DRAIN_WAIT, drained).await;
    Asked::Yes(exited)
}

/// A line when the stop program ended with an error, or could not be waited
/// for. Nothing when it ended well.
fn report(command: &StopCommand, shared: &Shared, ended: &io::Result<ExitStatus>) {
    let name = command.name;
    let why = match ended {
        Ok(status) if status.success() => return,
        Ok(status) => status.to_string(),
        Err(err) => err.to_string(),
    };
    warn!(service = %shared.id, %why, "{name} failed");
    shared.note(&format!(
        "marsad: {name} failed ({why}). {}",
        command.on_failure
    ));
}
