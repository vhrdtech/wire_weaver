//! `ww lifecycle`: what a device does with a level when its host is gone, and who holds it (SRV-118).

use crate::registry::{BoxFuture, CommandDef, Connection, DeviceUse, GlobalFlags, Ran, Run};
use crate::untrusted::escape;
use anyhow::{Context, Result, anyhow};
use clap::{FromArgMatches, Subcommand};
use wire_weaver_client::ww_client_server::hold::{HoldDescriptionOwned, HoldRecordOwned};
use wire_weaver_client::{DynClient, DynResource};

#[derive(Subcommand)]
pub(crate) enum LifecycleCommand {
    /// Show a level's hold: its terms, who has it, and how the last one ended
    Show {
        /// Path to a trait level, e.g. "motor" or "supply\[0\]"
        #[arg(value_name = "LEVEL")]
        path: String,
    },
}

/// The lines `ww lifecycle show` prints.
fn lines(about: &HoldDescriptionOwned) -> Vec<String> {
    let Some(terms) = &about.terms else {
        return vec!["can't be held".into()];
    };
    let rule = if terms.required {
        "required"
    } else {
        "optional"
    };
    let mut lines = vec![format!(
        "hold: {rule}, {} ms, at most {} ms",
        terms.time.get().0,
        terms.time_max.get().0
    )];
    if terms.keep_going {
        lines.push("may go on without a host".into());
    }
    lines.push(match &about.holder {
        Some(who) => format!("held by {}", escape(who)),
        None => "not held".into(),
    });
    lines.extend(about.last.as_ref().map(last));
    lines
}

fn last(record: &HoldRecordOwned) -> String {
    format!(
        "last held by {}: {:?} {} ms ago",
        escape(&record.who),
        record.event,
        record.ago.get().0
    )
}

async fn show(path: &str, device: &DynClient) -> Result<()> {
    let bundle = device
        .device_introspect()
        .ok_or_else(|| anyhow!("device did not provide introspection data"))?
        .api_bundle
        .clone();
    let walked = DynResource::root(bundle)
        .walk_mounted(device.cmd(), path)
        .await?;
    let hold = walked
        .resource
        .prepare_hold(walked.cmd(device.cmd()), "ww")?;
    let about = hold.describe().send().await;
    for line in lines(&about.with_context(|| format!("{path} can't be held"))?) {
        println!("{line}");
    }
    Ok(())
}

/// `ww lifecycle`.
fn command() -> clap::Command {
    let command = clap::Command::new("lifecycle")
        .about("What a device does with a level when its host is gone (SRV-118)")
        .subcommand_required(true)
        .arg_required_else_help(true);
    LifecycleCommand::augment_subcommands(command)
}

fn run(run: Run<'_>) -> BoxFuture<'_, Result<Ran>> {
    Box::pin(async move {
        match LifecycleCommand::from_arg_matches(&run.matches)? {
            LifecycleCommand::Show { path } => show(&path, run.device()).await?,
        }
        Ok(Ran::DONE)
    })
}

inventory::submit! {
    CommandDef::new("lifecycle", 65, command, run)
        .globals(&[("", GlobalFlags::Device)])
        .connection(|_| Ok(Connection::Device(DeviceUse::FULL)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_weaver::shrink_wrap::UNib32;
    use wire_weaver_client::ww_client_server::hold::{HoldTerms, Millis, WithoutHost};

    #[test]
    fn shows_terms_and_holder() {
        let ms = |ms| Millis::new(UNib32(ms));
        let mut about = HoldDescriptionOwned {
            terms: Some(HoldTerms {
                required: true,
                keep_going: false,
                time: ms(500),
                time_max: ms(1000),
                without_host: WithoutHost::Stop,
            }),
            holder: Some("bench\u{1b}[2J".into()),
            last: None,
            values: vec![],
        };
        let shown = lines(&about);
        assert_eq!(shown[0], "hold: required, 500 ms, at most 1000 ms");
        assert!(shown[1].starts_with("held by bench"));
        assert!(!shown[1].contains('\u{1b}'), "{shown:?}");
        about.terms = None;
        assert_eq!(lines(&about), ["can't be held"]);
    }
}
