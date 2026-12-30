//! A level of the device that stays under the protection of one program: armed through the trait `Arming` (SRV-122), or
//! under a hold (SRV-118). `ww arm`, `ww hold` and `ww lifecycle test` do the same with either.

use crate::cmd::hold::{holder, run_program};
use crate::cmd::lifecycle::{connect, device_and_level};
use crate::registry::{Ran, Run};
use crate::slot::explain_changed;
use crate::util::display_path;
use anyhow::{Context, Result, anyhow, bail};
use console::style;
use std::future::Future;
use std::time::Duration;
use tokio::time::MissedTickBehavior;
use wire_weaver_client::ww_arming::End;
use wire_weaver_client::ww_client_server::hold::{HoldEnd, Millis};
use wire_weaver_client::{Armed, DynResource, Error, Hold};

/// A level this program has. Dropping it tells the device that the program is lost.
#[derive(Debug)]
pub enum Guard {
    /// Armed through the trait `Arming`.
    Armed(Armed),
    /// Under a hold.
    Held(Hold),
}

impl Guard {
    /// The time in force: the device waits this long for a sign of life.
    pub fn time(&self) -> Millis<u32> {
        match self {
            Guard::Armed(armed) => armed.time(),
            Guard::Held(hold) => hold.time(),
        }
    }

    /// How often a sign of life is due.
    pub fn sign_every(&self) -> Duration {
        match self {
            Guard::Armed(armed) => armed.ping_every(),
            Guard::Held(hold) => hold.feed_every(),
        }
    }

    /// Whether the outputs stay on without the program because a person chose so. A hold doesn't say it.
    pub fn keeps_going(&self) -> bool {
        match self {
            Guard::Armed(armed) => armed.keeps_going(),
            Guard::Held(_) => false,
        }
    }

    /// A sign of life.
    ///
    /// # Errors
    ///
    /// [Error::ArmingLost] or [Error::HoldLost] once the level is lost, or the device's refusal.
    pub async fn alive(&self) -> Result<(), Error> {
        match self {
            Guard::Armed(armed) => armed.alive().await,
            Guard::Held(hold) => hold.alive().await,
        }
    }

    /// A sign of life that has to go through: a hold's refusal and a link's error are errors here.
    ///
    /// # Errors
    ///
    /// Those of [alive](Self::alive), and for a hold the link's.
    pub async fn sign(&self) -> Result<(), Error> {
        match self {
            Guard::Armed(armed) => armed.alive().await,
            Guard::Held(hold) => hold.feed().send().await.map(|_| ()),
        }
    }

    /// Ends it: closed when the program is `done`, lost otherwise.
    ///
    /// # Errors
    ///
    /// When it ended before, or the device doesn't answer.
    pub async fn end(self, done: bool) -> Result<(), Error> {
        match self {
            Guard::Armed(armed) => {
                let how = if done { End::Closed } else { End::Lost };
                armed.disarm(how).send().await
            }
            Guard::Held(hold) => {
                let how = if done { HoldEnd::Closed } else { HoldEnd::Lost };
                hold.end(how).send().await.map(|_| ())
            }
        }
    }

    /// What ending it is called.
    fn ending(&self) -> &'static str {
        match self {
            Guard::Armed(_) => "disarming the level",
            Guard::Held(_) => "ending the hold",
        }
    }
}

/// Gives a sign of life as often as [Guard::sign_every] says while `program` runs, then ends the protection: closed
/// when the program's exit code is 0, lost otherwise. `note` hears what the person should know. Gives the program's
/// exit code.
///
/// # Errors
///
/// When the program can't be run. The level is ended as lost then.
pub async fn guard_while(
    guard: Guard,
    program: impl Future<Output = Result<i32>>,
    note: &mut dyn FnMut(&str),
) -> Result<i32> {
    let mut every = tokio::time::interval(guard.sign_every());
    every.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut program = std::pin::pin!(program);
    let mut open = true;
    let code = loop {
        tokio::select! {
            biased;
            code = &mut program => break code,
            // waits no longer than until the next one is due, so that after two lost signs the third is in time
            _ = every.tick(), if open => match guard.alive().await {
                Ok(()) => {}
                Err(e @ (Error::HoldLost(_) | Error::ArmingLost(_))) => {
                    open = false;
                    note(&format!("{e}: the program runs on without protection"));
                }
                Err(e) => note(&format!("a sign of life failed: {e}")),
            },
        }
    };
    if open {
        let ending = guard.ending();
        let is_done = matches!(&code, Ok(0));
        if let Err(e) = guard.end(is_done).await {
            note(&format!(
                "{ending} failed, the device ends it by itself: {e}"
            ));
        }
    }
    code
}

/// What `ww arm` and `ww hold` were asked for.
pub(crate) struct Order<'a> {
    /// `arm` or `hold`
    pub(crate) command: &'static str,
    /// `[DEVICE] LEVEL`
    pub(crate) target: &'a [String],
    /// Milliseconds to ask for instead of the author's time
    pub(crate) time: Option<u32>,
    /// The program and its arguments
    pub(crate) program: &'a [String],
}

/// Takes the level as `order` says, runs the program under it, and exits with the program's code unless that is 0.
pub(crate) async fn run(run: &Run<'_>, order: Order<'_>) -> Result<Ran> {
    let Order {
        command,
        target,
        time,
        program,
    } = order;
    let (device, path) = device_and_level(target)?;
    let device = connect(run, device).await?;
    let bundle = device
        .device_introspect()
        .ok_or_else(|| anyhow!("the device sent no introspection data: `ww {command}` needs it"))?
        .api_bundle
        .clone();
    let walked = DynResource::root(bundle)
        .walk_mounted(device.cmd(), path)
        .await
        .with_context(|| format!("'{}'", display_path(path)))?;
    let cmd = walked.cmd(device.cmd()).clone();
    let level = &walked.resource;
    let who = holder(program.first().map(String::as_str).unwrap_or_default());
    let guard = if command == "arm" {
        crate::cmd::arm::take(level, &cmd, who, time).await
    } else if level.can_arm() {
        bail!(
            "'{0}' is armed, not held, on this device: use `ww arm {0} -- ..`",
            display_path(path)
        );
    } else {
        let hold = crate::cmd::hold::take(level, &cmd, who, time).await;
        hold.map(Guard::Held)
    };
    let guard = guard.map_err(|e| explain_changed(e, Some(&device)))?;
    let prefix = style(format!("ww {command}")).bold();
    let warning = style("warning:").yellow();
    let has = match &guard {
        Guard::Armed(_) => "armed",
        Guard::Held(_) => "holds",
    };
    eprintln!(
        "{prefix} {has} {} ({} ms)",
        display_path(path),
        guard.time().get()
    );
    if guard.keeps_going() {
        eprintln!(
            "{prefix}: {warning} a person chose that the outputs stay on without a program: the device won't switch \
             them off when this one is gone"
        );
    }
    let code = guard_while(guard, run_program(program), &mut |line| {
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
