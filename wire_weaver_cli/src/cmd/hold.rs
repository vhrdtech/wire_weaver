//! `ww hold DEVICE LEVEL -- CMD`: runs a program under a hold on a trait level (SRV-118), so that the device goes to
//! its safe state when the program fails or dies.

use crate::cmd::lifecycle::{connect, device_and_level};
use crate::registry::{BoxFuture, CommandDef, Connection, GlobalFlags, Ran, Run};
use crate::util::display_path;
use anyhow::{Context, Result, anyhow};
use clap::{Args, FromArgMatches, ValueHint};
use clap_complete::ArgValueCandidates;
use console::style;
use std::future::Future;
use std::path::Path;
use std::time::Duration;
use tokio::time::MissedTickBehavior;
use wire_weaver_client::ww_client_server::hold::{HoldEnd, Millis};
use wire_weaver_client::{DynResource, Error, Hold};

#[derive(Args)]
pub(crate) struct HoldArgs {
    /// [DEVICE] LEVEL: the device's serial number or hub key (usb:VID:PID:SERIAL), left out when a flag, variable or
    /// ww.toml selects it; then the path to a trait level that can be held, e.g. "motor" or "supply[0]"
    #[arg(value_name = "TARGET", required = true, num_args = 1..=2)]
    #[arg(add = ArgValueCandidates::new(crate::complete::device_keys))]
    target: Vec<String>,
    /// Ask for this hold time in milliseconds instead of the author's; the device cuts it to what the level allows
    #[arg(long, value_name = "MS")]
    time: Option<u32>,
    /// The program and its arguments, after `--`
    #[arg(last = true, required = true, num_args = 1.., value_hint = ValueHint::CommandWithArguments)]
    command: Vec<String>,
}

/// Feeds `hold` every quarter of its time while `program` runs, then ends it: `Closed` when the program's exit code is
/// 0, `Lost` otherwise. `note` hears what the person should know. Gives the program's exit code.
///
/// # Errors
///
/// When the program can't be run. The hold is ended as lost then.
pub async fn hold_while(
    hold: Hold,
    program: impl Future<Output = Result<i32>>,
    note: &mut dyn FnMut(&str),
) -> Result<i32> {
    let time = Duration::from_millis(hold.time().get().into());
    let mut every = tokio::time::interval(time / 4);
    every.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut program = std::pin::pin!(program);
    let mut open = true;
    let code = loop {
        tokio::select! {
            biased;
            code = &mut program => break code,
            // waits a third of the time at most, so that after two lost signs the third is still in time
            _ = every.tick(), if open => match hold.alive().await {
                Ok(()) => {}
                Err(e @ Error::HoldLost(_)) => {
                    open = false;
                    note(&format!("{e}: the program runs on without protection"));
                }
                Err(e) => note(&format!("a sign of life failed: {e}")),
            },
        }
    };
    if open {
        let how = match &code {
            Ok(0) => HoldEnd::Closed,
            _ => HoldEnd::Lost,
        };
        if let Err(e) = hold.end(how).send().await {
            note(&format!(
                "ending the hold failed, the device ends it by itself: {e}"
            ));
        }
    }
    code
}

/// Takes the hold of `level` as `who`, asking for `time` when given.
///
/// # Errors
///
/// When the level can't be held or another program holds it.
pub async fn take(
    level: &DynResource,
    cmd: &wire_weaver_client::Commander,
    who: &str,
    time: Option<u32>,
) -> Result<Hold> {
    // the program that works on the level is another one, which a claim taken by `ww` would refuse
    let mut hold = level.prepare_hold(cmd, who)?.without_claim();
    if let Some(ms) = time {
        hold = hold.time(Millis::new(ms));
    }
    hold.take()
        .await
        .with_context(|| format!("taking the hold on '{}'", display_path(level.path())))
}

/// The name the hold is taken by: the program's, without its directory.
fn holder(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
}

/// Runs `command` with this terminal and waits for it. Ctrl+C reaches it from the terminal (its process group, its
/// console); this program only keeps running meanwhile, to end the hold after. SIGTERM and SIGHUP sent to this
/// program are passed on to it, so that it doesn't run on without its hold.
async fn run_program(command: &[String]) -> Result<i32> {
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

/// `ww hold`.
fn command() -> clap::Command {
    HoldArgs::augment_args(clap::Command::new("hold"))
        .override_usage("ww hold [OPTIONS] [DEVICE] LEVEL -- <COMMAND>...")
        .about("Run a program under a hold on a level: the device acts when the program fails or dies (SRV-118)")
        .long_about(
            "Run a program under a hold on a trait level (SRV-118).\n\n\
             `ww` takes the hold, gives the signs of life while the program runs and ends the hold when it exits: \
             closed with exit code 0, lost otherwise. It exits with the program's exit code. When `ww` itself dies, \
             the device acts after the hold time.\n\n\
             Examples:\n\n  ww hold 0B135A01 motor -- ./sweep.sh\n\n  \
             ww hold 0B135A01 supply[0] --time 200 -- python3 measure.py",
        )
}

fn run(run: Run<'_>) -> BoxFuture<'_, Result<Ran>> {
    Box::pin(async move {
        let args = HoldArgs::from_arg_matches(&run.matches)?;
        let (device, path) = device_and_level(&args.target)?;
        let device = connect(&run, device).await?;
        let bundle = device
            .device_introspect()
            .ok_or_else(|| anyhow!("the device sent no introspection data: `ww hold` needs it"))?
            .api_bundle
            .clone();
        let walked = DynResource::root(bundle)
            .walk_mounted(device.cmd(), path)
            .await
            .with_context(|| format!("'{}'", display_path(path)))?;
        let cmd = walked.cmd(device.cmd()).clone();
        let program = args.command.first().map(String::as_str).unwrap_or_default();
        let hold = take(&walked.resource, &cmd, holder(program), args.time).await?;
        let prefix = style("ww hold").bold();
        eprintln!(
            "{prefix} holds {} ({} ms)",
            display_path(path),
            hold.time().get()
        );
        let code = hold_while(hold, run_program(&args.command), &mut |line| {
            eprintln!("{prefix}: {} {line}", style("warning:").yellow());
        })
        .await;
        let disconnected = device.disconnect().asynch().await;
        let code = code?;
        disconnected?;
        if code != 0 {
            std::process::exit(code);
        }
        Ok(Ran::DONE)
    })
}

inventory::submit! {
    CommandDef::new("hold", 66, command, run)
        .globals(&[("", GlobalFlags::Device)])
        .connection(|_| Ok(Connection::SELECTION))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_holder_is_named_by_its_program() {
        assert_eq!(holder("/usr/bin/python3"), "python3");
        assert_eq!(holder("sweep.sh"), "sweep.sh");
    }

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
