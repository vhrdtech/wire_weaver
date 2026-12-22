//! `ww bus decode FILE` (CBUS-8): a capture of a CAN bus as Chorus messages with the names of the bus API. The
//! decoding is `ww_chorus_decode`; this module finds the API and prints the lines.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, ValueHint};
use wire_weaver_client::snapshots::Resolver;
use wire_weaver_client::ww_self::ApiBundleOwned;
use ww_chorus_decode::{Candump, CaptureError, CaptureSource, Decoder, Names, discovery_version};

use super::API_ID;
use crate::registry::Ran;
use crate::untrusted::escape;

/// Show a capture of a CAN bus as messages, with nodes, items and values by name
///
/// The names come from the bus API, by --api or --bundle. Without it, items show as numbers and values as bytes. Lost,
/// broken and foreign frames show in their place.
///
/// Examples:
///
///   ww bus decode bus.log --api tests/chorus_bus_api
///   candump -L can0 | ww bus decode - --bundle robot.ron
#[derive(Args)]
#[command(verbatim_doc_comment)]
pub(super) struct DecodeArgs {
    /// The capture, a log of `candump -L`; `-` reads it from stdin
    #[arg(value_hint = ValueHint::FilePath)]
    file: PathBuf,

    /// Folder of the crate that defines the bus API
    #[arg(id = API_ID, long = "api", value_name = "DIR", value_hint = ValueHint::DirPath, conflicts_with = "bundle")]
    api: Option<PathBuf>,

    /// Trait name, when the crate has more than one
    #[arg(long, value_name = "TRAIT", requires = API_ID)]
    name: Option<String>,

    /// The bus API in a saved bundle (`.ron`, see `ww api save`)
    #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
    bundle: Option<PathBuf>,
}

/// `ww bus decode`.
pub(super) fn decode(args: DecodeArgs) -> Result<Ran> {
    let decoder = Decoder::new(names(&args)?);
    let out = io::stdout().lock();
    let decoded = if args.file.as_os_str() == "-" {
        print_events(io::stdin().lock(), "stdin", decoder, out)
    } else {
        let name = args.file.display().to_string();
        let file = File::open(&args.file).with_context(|| format!("opening {name}"))?;
        print_events(BufReader::new(file), &name, decoder, out)
    };
    match decoded {
        // `ww bus decode bus.log | head`
        Err(e) if is_broken_pipe(&e) => Ok(Ran::DONE),
        decoded => decoded.map(|()| Ran::DONE),
    }
}

fn is_broken_pipe(error: &anyhow::Error) -> bool {
    let error = error.downcast_ref::<io::Error>();
    error.is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
}

/// What the arguments tell of the bus, and Chorus's own roles.
fn names(args: &DecodeArgs) -> Result<Names> {
    let resolver = Resolver::global();
    let mut names = match load_bundle(args)? {
        Some(mut bundle) => {
            put_back_skipped(resolver, &mut bundle, "the bus API");
            Names::new(bundle)?
        }
        None => Names::default(),
    };
    match resolver.snapshot(&discovery_version()) {
        Some(roles) => {
            let mut roles = roles.clone();
            put_back_skipped(resolver, &mut roles, "the discovery roles");
            names.add_roles(roles)?;
        }
        None => tracing::warn!("no snapshot of ww_chorus_api, the discovery roles show as bytes"),
    }
    Ok(names)
}

/// Puts the definitions that `bundle` skipped back, and warns about those that are not found.
fn put_back_skipped(resolver: &Resolver, bundle: &mut ApiBundleOwned, of: &str) {
    let missing = resolver.inline_skipped(bundle).not_inlined.len();
    if missing > 0 {
        tracing::warn!("{missing} definitions of {of} not found, their values show as bytes");
    }
}

fn load_bundle(args: &DecodeArgs) -> Result<Option<ApiBundleOwned>> {
    if let Some(path) = &args.api {
        return wire_weaver_core::load(path, args.name.clone(), false).map(Some);
    }
    if let Some(path) = &args.bundle {
        let bundle = wire_weaver_evolution::snapshot_files::parse(path).map_err(|e| anyhow!(e))?;
        return Ok(Some(bundle));
    }
    Ok(None)
}

/// Prints the events of the log `input`. A line that can't be read is printed as such, in its place.
fn print_events(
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

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(log: &str) -> (Result<()>, String) {
        let mut out = Vec::new();
        let decoder = Decoder::new(Names::default());
        let result = print_events(log.as_bytes(), "bus.log", decoder, &mut out);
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
