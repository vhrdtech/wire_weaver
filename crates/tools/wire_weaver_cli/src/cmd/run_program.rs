//! Runs the program of `ww arm` with this terminal, and passes on what is meant for it.

use anyhow::{Context, Result};

/// Runs `command` with this terminal and waits for it. Ctrl+C reaches it from the terminal (its process group, its
/// console); this program only keeps running meanwhile, to disarm the level after. SIGTERM and SIGHUP sent to this
/// program are passed on to it, so that it doesn't run on without its protection.
pub(crate) async fn run_program(command: &[String]) -> Result<i32> {
    let (program, args) = command.split_first().context("no command to run")?;
    // before the program starts: none of them may end this one and leave it behind
    #[cfg(unix)]
    let (mut terminate, mut hangup) = {
        use tokio::signal::unix::{SignalKind, signal};
        (
            signal(SignalKind::terminate())?,
            signal(SignalKind::hangup())?,
        )
    };
    let mut child = std::process::Command::new(program)
        .args(args)
        .spawn()
        .with_context(|| format!("starting {program}"))?;
    #[cfg(unix)]
    let pid = i32::try_from(child.id())
        .ok()
        .and_then(rustix::process::Pid::from_raw);
    let wait = tokio::task::spawn_blocking(move || child.wait());
    tokio::pin!(wait);
    loop {
        #[cfg(unix)]
        let stop = async {
            tokio::select! {
                _ = terminate.recv() => rustix::process::Signal::TERM,
                _ = hangup.recv() => rustix::process::Signal::HUP,
            }
        };
        #[cfg(not(unix))]
        let stop = std::future::pending::<()>();
        tokio::select! {
            biased;
            status = &mut wait => {
                return Ok(exit_code(status?.with_context(|| format!("waiting for {program}"))?));
            }
            // the program got it too and decides what it means
            _ = tokio::signal::ctrl_c() => {}
            signal = stop => {
                #[cfg(unix)]
                if let Some(pid) = pid
                    && let Err(e) = rustix::process::kill_process(pid, signal)
                {
                    tracing::debug!("the signal is not passed on: {e}");
                }
                #[cfg(not(unix))]
                let () = signal;
            }
        }
    }
}

/// The program's exit code, 128 + the signal that ended it (Unix).
fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return 128 + signal;
    }
    status.code().unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_signal_to_ww_reaches_the_program() {
        for (name, number) in [("TERM", 15), ("HUP", 1)] {
            // the program signals its parent, this process, and waits to be told
            let script = format!("kill -{name} $PPID; exec sleep 600");
            let command = ["sh".to_owned(), "-c".to_owned(), script];
            let code = run_program(&command).await.expect("sh runs");
            assert_eq!(code, 128 + number, "{name}");
        }
    }
}
