//! `ww arm`: runs a program while a level of the device is armed for it (SRV-122), through
//! [Arming](wire_weaver_client::ww_arming::Arming). On a device that takes holds instead, it takes one.

use crate::cmd::guard::{self, Guard, Order};
use crate::cmd::lifecycle::level_decl;
use crate::registry::{BoxFuture, CommandDef, Connection, GlobalFlags, Ran, Run};
use crate::util::display_path;
use anyhow::{Context, Result, bail};
use clap::{Args, FromArgMatches, ValueHint};
use clap_complete::ArgValueCandidates;
use tracing::level_filters::LevelFilter;
use wire_weaver_client::ww_client_server::hold::Millis;
use wire_weaver_client::{Commander, DynResource};

#[derive(Args)]
struct ArmArgs {
    /// [DEVICE] LEVEL: the device's serial number or hub key (usb:VID:PID:SERIAL), left out when a flag, variable or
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

/// Arms `level` as `who`, asking for `time` milliseconds when given. The level's API decides how: a level with a hold
/// and without the trait `Arming` is held.
///
/// # Errors
///
/// When the level can't be armed or another program has it.
pub async fn take(
    level: &DynResource,
    cmd: &Commander,
    who: &str,
    time: Option<u32>,
) -> Result<Guard> {
    let name = display_path(level.path());
    if level.arming().is_none() {
        if level_decl(level).is_none_or(|decl| decl.hold.is_none()) {
            bail!("'{name}' can't be armed: `ww lifecycle show` lists the levels that can");
        }
        let hold = crate::cmd::hold::take(level, cmd, who, time).await?;
        return Ok(Guard::Held(hold));
    }
    // the program that works on the level is another one, which a claim taken by `ww` would refuse
    let mut arm = level.prepare_arm(cmd, who)?.without_claim();
    if let Some(ms) = time {
        arm = arm.time(Millis::new(ms));
    }
    let armed = arm.send().await;
    Ok(Guard::Armed(
        armed.with_context(|| format!("arming '{name}'"))?,
    ))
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
             A device that takes holds instead gets one, as with `ww hold`.\n\n\
             Examples:\n\n  ww arm 0B135A01 motor -- ./sweep.sh\n\n  \
             ww arm 0B135A01 supply[0] --time 200 -- python3 measure.py",
        )
}

fn run(run: Run<'_>) -> BoxFuture<'_, Result<Ran>> {
    Box::pin(async move {
        let args = ArmArgs::from_arg_matches(&run.matches)?;
        let order = Order {
            command: "arm",
            target: &args.target,
            time: args.time,
            program: &args.command,
        };
        guard::run(&run, order).await
    })
}

inventory::submit! {
    CommandDef::new("arm", 66, command, run)
        .globals(&[("", GlobalFlags::Device)])
        .connection(|_| Ok(Connection::SELECTION))
        // the output is the program's, not a place for how `ww` connects
        .log_level(|_| LevelFilter::WARN)
}
