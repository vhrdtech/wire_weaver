//! `ww arm`: runs a program while a level of the device is armed for it (SRV-122), through
//! [Arming](wire_weaver_client::ww_arming::Arming).

use crate::cmd::lifecycle::{connect, device_and_level};
use crate::cmd::run_program::run_program;
use crate::registry::{BoxFuture, CommandDef, Connection, GlobalFlags, Ran, Run};
use crate::slot::explain_changed;
use crate::util::display_path;
use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, FromArgMatches, ValueHint};
use clap_complete::ArgValueCandidates;
use console::style;
use std::path::Path;
use tokio::time::MissedTickBehavior;
use tracing::level_filters::LevelFilter;
use wire_weaver_client::ww_arming::End;
use wire_weaver_client::ww_si::Millis;
use wire_weaver_client::{Armed, Commander, DynResource, Error};

#[derive(Args)]
struct ArmArgs {
    /// [DEVICE] LEVEL: the device's serial number or a key `ww list` shows, left out when a flag, variable or
    /// ww.toml selects it; then the path to a trait level that can be armed, e.g. "motor" or "supply[0]"
    #[arg(value_name = "TARGET", required = true, num_args = 1..=2)]
    #[arg(add = ArgValueCandidates::new(crate::complete::device_keys))]
    target: Vec<String>,
    /// Ask for this time in milliseconds instead of the author's: the device waits that long for a ping, and cuts a
    /// longer time to what the level allows
    #[arg(long, value_name = "MS")]
    time: Option<u32>,
    /// The program and its arguments, after `--`
    #[arg(last = true, required = true, num_args = 1.., value_hint = ValueHint::CommandWithArguments)]
    command: Vec<String>,
}

/// Arms `level` as `who`, asking for `time` milliseconds when given.
///
/// # Errors
///
/// When the level can't be armed or another program has it.
pub async fn take(
    level: &DynResource,
    cmd: &Commander,
    who: &str,
    time: Option<u32>,
) -> Result<Armed> {
    let name = display_path(level.path());
    if !level.can_arm() {
        bail!("'{name}' can't be armed: `ww lifecycle show` lists the levels that can");
    }
    // the program that works on the level is another one, which a claim taken by `ww` would refuse
    let mut arm = level.prepare_arm(cmd, who)?.without_claim();
    if let Some(ms) = time {
        arm = arm.time(Millis::new(ms));
    }
    let armed = arm.send().await;
    armed.with_context(|| format!("arming '{name}'"))
}

/// Pings as often as [Armed::ping_every] says while `program` runs, then disarms the level: closed when the program's
/// exit code is 0, lost otherwise. `note` hears what the person should know. Gives the program's exit code.
///
/// # Errors
///
/// When the program can't be run. The level is disarmed as lost then.
pub async fn arm_while(
    armed: Armed,
    program: impl Future<Output = Result<i32>>,
    note: &mut dyn FnMut(&str),
) -> Result<i32> {
    let mut every = tokio::time::interval(armed.ping_every());
    every.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut program = std::pin::pin!(program);
    let mut is_armed = true;
    let code = loop {
        tokio::select! {
            biased;
            code = &mut program => break code,
            // waits no longer than until the next one is due, so that after two lost pings the third is in time
            _ = every.tick(), if is_armed => match armed.alive().await {
                Ok(()) => {}
                Err(e @ Error::ArmingLost(_)) => {
                    is_armed = false;
                    note(&format!("{e}: the program runs on without protection"));
                }
                Err(e) => note(&format!("a ping failed: {e}")),
            },
        }
    };
    if is_armed {
        let how = if matches!(&code, Ok(0)) {
            End::Closed
        } else {
            End::Lost
        };
        if let Err(e) = armed.disarm(how).send().await {
            note(&format!(
                "disarming the level failed, the device ends it by itself: {e}"
            ));
        }
    }
    code
}

/// The name the level is armed by: the program's, without its directory.
fn name_of(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
}

/// Arms the level as `args` say, runs the program, and exits with the program's code unless that is 0.
async fn arm(run: &Run<'_>, args: &ArmArgs) -> Result<Ran> {
    let (device, path) = device_and_level(&args.target)?;
    let device = connect(run, device).await?;
    let bundle = device
        .device_introspect()
        .ok_or_else(|| anyhow!("the device sent no introspection data: `ww arm` needs it"))?
        .api_bundle
        .clone();
    let walked = DynResource::root(bundle)
        .walk_mounted(device.cmd(), path)
        .await
        .with_context(|| format!("'{}'", display_path(path)))?;
    let cmd = walked.cmd(device.cmd()).clone();
    let who = name_of(args.command.first().map(String::as_str).unwrap_or_default());
    let armed = take(&walked.resource, &cmd, who, args.time)
        .await
        .map_err(|e| explain_changed(e, Some(&device)))?;
    let prefix = style("ww arm").bold();
    let warning = style("warning:").yellow();
    eprintln!(
        "{prefix} armed {} ({} ms)",
        display_path(path),
        armed.time().get()
    );
    if armed.keeps_going() {
        eprintln!(
            "{prefix}: {warning} a person chose that the outputs stay on without a program: the device won't switch \
             them off when this one is gone"
        );
    }
    let code = arm_while(armed, run_program(&args.command), &mut |line| {
        eprintln!("{prefix}: {warning} {line}");
    })
    .await;
    let disconnected = device.disconnect().asynch().await;
    let code = code?;
    disconnected?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(Ran::DONE)
}

/// `ww arm`.
fn command() -> clap::Command {
    ArmArgs::augment_args(clap::Command::new("arm"))
        .override_usage("ww arm [OPTIONS] [DEVICE] LEVEL -- <COMMAND>...")
        .about("Run a program with a level armed: the device goes safe when the program fails or dies (SRV-122)")
        .long_about(
            "Run a program with a trait level armed for it (SRV-122).\n\n\
             `ww` arms the level, pings the device while the program runs and disarms the level when it exits: closed \
             with exit code 0, lost otherwise. The device then writes the level's safe values. `ww` exits with the \
             program's exit code. When `ww` itself dies, the device acts once the time is over, and at once behind \
             the ww hub.\n\n\
             Examples:\n\n  ww arm 0B135A01 motor -- ./sweep.sh\n\n  \
             ww arm 0B135A01 supply[0] --time 200 -- python3 measure.py",
        )
}

fn run(run: Run<'_>) -> BoxFuture<'_, Result<Ran>> {
    Box::pin(async move {
        let args = ArmArgs::from_arg_matches(&run.matches)?;
        arm(&run, &args).await
    })
}

inventory::submit! {
    CommandDef::new("arm", 66, command, run)
        .globals(&[("", GlobalFlags::Device)])
        .connection(|_| Ok(Connection::SELECTION))
        // the output is the program's, not a place for how `ww` connects
        .log_level(|_| LevelFilter::WARN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_is_armed_by_the_name_of_its_program() {
        assert_eq!(name_of("/usr/bin/python3"), "python3");
        assert_eq!(name_of("sweep.sh"), "sweep.sh");
    }
}
