//! `ww bus-decode FILE` (CBUS-8): a capture of a CAN bus as Chorus messages with the names of the bus API. The
//! decoding is `ww_chorus_decode`; this module finds the API and prints the lines.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, FromArgMatches};
use tracing::level_filters::LevelFilter;
use wire_weaver_client::snapshots::Resolver;
use wire_weaver_client::ww_self::ApiBundleOwned;
use ww_chorus_decode::{Candump, CaptureError, CaptureSource, Decoder, Names, discovery_version};

use crate::registry::{BoxFuture, CommandDef, Ran, Run};
use crate::untrusted::escape;

#[derive(Args)]
struct BusDecodeArgs {
    /// The capture, a log of `candump -L`; `-` reads it from stdin
    file: PathBuf,

    /// Take the bus API from the crate that defines its `#[chorus_bus]` trait
    #[arg(long("crate"), value_name = "PATH", conflicts_with = "bundle")]
    crate_path: Option<PathBuf>,

    /// Trait name, when the crate has more than one
    #[arg(long("trait"), requires = "crate_path")]
    trait_name: Option<String>,

    /// Take the bus API from a saved bundle (`.ron`, see `ww api save`)
    #[arg(long)]
    bundle: Option<PathBuf>,
}

fn bus_decode(args: &BusDecodeArgs) -> Result<()> {
    let decoder = Decoder::new(names(args)?);
    let out = io::stdout().lock();
    let decoded = if args.file.as_os_str() == "-" {
        decode(io::stdin().lock(), "stdin", decoder, out)
    } else {
        let name = args.file.display().to_string();
        let file = File::open(&args.file).with_context(|| format!("opening {name}"))?;
        decode(BufReader::new(file), &name, decoder, out)
    };
    match decoded {
        // `ww bus-decode bus.log | head`
        Err(e) if is_broken_pipe(&e) => Ok(()),
        decoded => decoded,
    }
}

fn is_broken_pipe(error: &anyhow::Error) -> bool {
    let error = error.downcast_ref::<io::Error>();
    error.is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
}

/// What the arguments tell of the bus, and Chorus's own roles.
fn names(args: &BusDecodeArgs) -> Result<Names> {
    let resolver = Resolver::global();
    let mut names = match load_bundle(args)? {
        Some(mut bundle) => {
            let missing = resolver.inline_skipped(&mut bundle).not_inlined.len();
            if missing > 0 {
                tracing::warn!("{missing} type definitions not found, their values show as bytes");
            }
            Names::new(bundle)?
        }
        None => Names::default(),
    };
    match resolver.snapshot(&discovery_version()) {
        Some(roles) => {
            let mut roles = roles.clone();
            resolver.inline_skipped(&mut roles);
            names.add_roles(roles)?;
        }
        None => tracing::warn!("no snapshot of ww_chorus_api, the discovery roles show as bytes"),
    }
    Ok(names)
}

fn load_bundle(args: &BusDecodeArgs) -> Result<Option<ApiBundleOwned>> {
    if let Some(path) = &args.crate_path {
        return wire_weaver_core::load(path, args.trait_name.clone(), false).map(Some);
    }
    if let Some(path) = &args.bundle {
        let bundle = wire_weaver_evolution::snapshot_files::parse(path).map_err(|e| anyhow!(e))?;
        return Ok(Some(bundle));
    }
    Ok(None)
}

/// Prints the events of the log `input`. A line that can't be read is printed as such, in its place.
fn decode(
    input: impl BufRead,
    name: &str,
    mut decoder: Decoder,
    mut out: impl Write,
) -> Result<()> {
    let mut source = Candump::new(input);
    let (mut frames, mut unreadable) = (0u64, 0u64);
    while let Some(record) = source.next_record() {
        match record {
            Ok(record) => {
                frames += 1;
                for event in decoder.push(&record) {
                    writeln!(out, "{}", escape(&event.to_string()))?;
                }
            }
            Err(e @ CaptureError::Line { .. }) => {
                unreadable += 1;
                writeln!(out, "{}", escape(&e.to_string()))?;
            }
            Err(e @ CaptureError::Read(_)) => {
                return Err(e).with_context(|| format!("reading {name}"));
            }
        }
    }
    for event in decoder.finish() {
        writeln!(out, "{}", escape(&event.to_string()))?;
    }
    out.flush()?;
    if frames == 0 && unreadable > 0 {
        bail!("no line of {name} is a frame in the format of `candump -L`");
    }
    Ok(())
}

/// `ww bus-decode`.
fn command() -> clap::Command {
    BusDecodeArgs::augment_args(clap::Command::new("bus-decode"))
        .about("Show a capture of a CAN bus as Chorus messages, with nodes, items and values by name (CBUS-8)")
        .long_about(
            "Show a capture of a CAN bus as Chorus messages, with nodes, items and values by name (CBUS-8)\n\n\
             The names come from the bus API, by --crate or --bundle. Without it, items show as numbers and values \
             as bytes. Lost, broken and foreign frames show in their place. Examples:\n\n  \
             ww bus-decode bus.log --crate robot_bus_api\n  \
             candump -L can0 | ww bus-decode - --bundle robot.ron",
        )
}

fn run(run: Run<'_>) -> BoxFuture<'_, Result<Ran>> {
    Box::pin(async move {
        let args = BusDecodeArgs::from_arg_matches(&run.matches)?;
        bus_decode(&args)?;
        Ok(Ran::DONE)
    })
}

inventory::submit! {
    CommandDef::new("bus-decode", 55, command, run).log_level(|_| LevelFilter::WARN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(log: &str) -> (Result<()>, String) {
        let mut out = Vec::new();
        let decoder = Decoder::new(Names::default());
        let result = decode(log.as_bytes(), "bus.log", decoder, &mut out);
        (result, String::from_utf8(out).expect("text"))
    }

    #[test]
    fn lines_that_are_no_frames_keep_their_place() {
        let log = "(1.000000) can0 123#01\nnoise\n(1.000001) can0 123#02\n";
        let (result, out) = decoded(log);
        result.expect("some lines are frames");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3, "{out}");
        assert!(lines[1].starts_with("line 2: "), "{out}");
    }

    #[test]
    fn a_file_of_another_format_is_an_error() {
        let (result, _) = decoded("one\ntwo\n");
        let error = result.expect_err("no line is a frame").to_string();
        assert!(error.contains("bus.log"), "{error}");
        decoded("").0.expect("an empty capture is fine");
    }

    #[test]
    fn control_characters_of_the_log_are_escaped() {
        let (_, out) = decoded("(1.000000) c\u{1b}[31m 123#01\n");
        assert!(!out.contains('\u{1b}'), "{out:?}");
    }
}
