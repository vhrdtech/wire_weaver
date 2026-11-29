//! What the book's Evolution in depth chapters show of `thermo_api`, checked against `docs/generated/thermo/`: the
//! checker's and the diff's transcripts over its snapshots, and the figure of its wire lines drawn from the snapshot
//! files' names.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

use wire_weaver::ww_version::WireVersion;
use wire_weaver_cli::cmd::api::check::{self, CheckOptions};
use wire_weaver_cli::cmd::api::diff;
use wire_weaver_evolution::snapshot_files::{self, CrateFile};
use ww_si::Fixed;
use ww_si::prefix::Centi;
use ww_si::units::Kelvin;

const SNAPSHOTS: &str = "tests/thermo_api/api_snapshots";

/// Runs from the repository root without colours, so that the paths and the text are what a reader sees there.
fn at_repository_root() {
    console::set_colors_enabled(false);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_current_dir(&root).expect("the repository root");
}

/// The text of `ww api check` on `path`, with the command line in front.
fn check_transcript(args: &str, path: &str, options: CheckOptions) -> String {
    let checked = check::render(path.into(), options).expect("checks");
    assert_eq!(checked.verdict, Ok(()), "{}", checked.text);
    format!("$ ww api check {args}\n{}", checked.text)
}

/// A new revision of line 1: `calibrate` arrived in 2.1.0 at w1.1.
#[test]
fn book_output_check_revision() {
    at_repository_root();
    let path = format!("{SNAPSHOTS}/thermo_api_2_1_0.wire_v1.Thermo@w1.1.ron");
    let text = check_transcript(&path, &path, CheckOptions::default());
    book_outputs::check("thermo/check_revision.txt", &text);
}

/// The break from line 1 to line 2: the 1.0.0 snapshot against line 2's first one, 2.0.0 at w2.0.
#[test]
fn book_output_check_break() {
    at_repository_root();
    let path = format!("{SNAPSHOTS}/thermo_api_2_0_0.wire_v2.Thermo@w2.0.ron");
    let against = format!("{SNAPSHOTS}/thermo_api_1_0_0.ron");
    let text = check_transcript(
        &format!("{path} \\\n    --against {against}"),
        &path,
        CheckOptions {
            against: Some(against.clone().into()),
            ..CheckOptions::default()
        },
    );
    book_outputs::check("thermo/check_break.txt", &text);
}

/// The crate as its own `tests/evolution.rs` checks it: every root against its snapshot of the current version.
#[test]
fn book_output_check_roots() {
    at_repository_root();
    let text = check_transcript(
        "tests/thermo_api",
        "tests/thermo_api",
        CheckOptions::default(),
    );
    book_outputs::check("thermo/check_roots.txt", &text);
}

/// Every change of line 1's revision w1.2, doc comments included.
#[test]
fn book_output_diff_revision() {
    at_repository_root();
    let path = format!("{SNAPSHOTS}/thermo_api_2_2_0.wire_v1.Thermo@w1.2.ron");
    let text = diff::render(path.clone().into(), None).expect("diffs");
    book_outputs::check(
        "thermo/diff_revision.txt",
        &format!("$ ww api diff {path}\n{text}"),
    );
}

/// What a crate version holds of one wire line in the figure.
#[derive(Clone, Copy, PartialEq)]
enum Cell {
    /// A snapshot at this wire version.
    Saved(WireVersion),
    /// The record of the line's retirement.
    Retired,
}

/// The wire version of every line in every crate version that has snapshots: `(crate version, line) -> cell`.
fn wire_lines() -> BTreeMap<(u32, u32, u32), BTreeMap<u32, Cell>> {
    let files = snapshot_files::crate_files(Path::new(SNAPSHOTS), "thermo_api").expect("lists");
    let mut versions: BTreeMap<_, BTreeMap<_, _>> = BTreeMap::new();
    for file in files {
        let (line, cell) = match file.kind {
            CrateFile::Root { wire, .. } => (wire.line.0, Cell::Saved(wire)),
            CrateFile::Removed { wire, .. } => (wire.line.0, Cell::Retired),
            CrateFile::Crate => {
                let bundle = snapshot_files::parse(&file.path).expect("parses");
                let wire = bundle
                    .wire
                    .expect("a snapshot of this crate has a wire version");
                (wire.line.0, Cell::Saved(wire))
            }
        };
        versions.entry(file.version).or_default().insert(line, cell);
    }
    versions
}

const LABEL_WIDTH: u32 = 80;
const COLUMN_WIDTH: u32 = 76;
const HEADER_HEIGHT: u32 = 40;
const ROW_HEIGHT: u32 = 40;
const CELL_HEIGHT: u32 = 28;
const LEGEND_HEIGHT: u32 = 50;

/// The figure: crate versions left to right, a row per wire line, each cell the wire version that crate version
/// speaks on that line. A cell whose wire version differs from the one to its left is a new revision or line.
fn wire_lines_svg() -> String {
    let versions = wire_lines();
    let lines: Vec<u32> = {
        let mut lines: Vec<u32> = versions.values().flat_map(|l| l.keys().copied()).collect();
        lines.sort_unstable();
        lines.dedup();
        lines
    };
    let columns = u32::try_from(versions.len()).expect("a few versions");
    let rows = u32::try_from(lines.len()).expect("a few lines");
    let width = LABEL_WIDTH + columns * COLUMN_WIDTH + 20;
    let height = HEADER_HEIGHT + rows * ROW_HEIGHT + LEGEND_HEIGHT;
    let mut s = String::new();
    let w = &mut s;
    writeln!(
        w,
        r#"<svg class="ww-svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}" role="img" xmlns="http://www.w3.org/2000/svg">"#
    )
    .unwrap();
    writeln!(
        w,
        "  <title>The temperature logger's wire lines over its versions</title>"
    )
    .unwrap();
    writeln!(
        w,
        "  <desc>A table of thermo_api's crate versions, left to right, against its wire lines, top to bottom. Each \
         cell holds the wire version that crate version speaks on that line, as its snapshot files name it. Marked \
         cells start a new revision or a new line; the last cell of line 1 records its retirement.</desc>"
    )
    .unwrap();
    let column_x = |i: u32| LABEL_WIDTH + i * COLUMN_WIDTH;
    writeln!(w, "  <!-- crate versions -->").unwrap();
    for (i, (major, minor, patch)) in (0..).zip(versions.keys()) {
        writeln!(
            w,
            r#"  <text x="{}" y="24" text-anchor="middle" class="small mono">{major}.{minor}.{patch}</text>"#,
            column_x(i) + COLUMN_WIDTH / 2
        )
        .unwrap();
    }
    for (row, line) in (0..).zip(&lines) {
        let y = HEADER_HEIGHT + row * ROW_HEIGHT;
        writeln!(w, "  <!-- line {line} -->").unwrap();
        writeln!(
            w,
            r#"  <text x="10" y="{}" class="small strong">line {line}</text>"#,
            y + CELL_HEIGHT / 2 + 4
        )
        .unwrap();
        let mut previous = None;
        for (i, cells) in (0..).zip(versions.values()) {
            let Some(&cell) = cells.get(line) else {
                previous = None;
                continue;
            };
            let x = column_x(i) + 4;
            let (class, text) = match cell {
                Cell::Saved(wire) if previous == Some(cell) => ("faint", wire.to_string()),
                Cell::Saved(wire) => ("tint-blue", wire.to_string()),
                Cell::Retired => ("faint hatch", "retired".to_owned()),
            };
            writeln!(
                w,
                r#"  <rect x="{x}.5" y="{y}.5" width="{}" height="{CELL_HEIGHT}" rx="2" class="{class}"/>"#,
                COLUMN_WIDTH - 8
            )
            .unwrap();
            writeln!(
                w,
                r#"  <text x="{}" y="{}" text-anchor="middle" class="small mono">{text}</text>"#,
                x + (COLUMN_WIDTH - 8) / 2,
                y + CELL_HEIGHT / 2 + 4
            )
            .unwrap();
            previous = Some(cell);
        }
    }
    let y = HEADER_HEIGHT + rows * ROW_HEIGHT + 14;
    writeln!(w, "  <!-- legend -->").unwrap();
    for (x, class, text) in [
        (10, "tint-blue", "a new line or revision"),
        (210, "faint", "the same wire as before"),
        (410, "faint hatch", "the line retired"),
    ] {
        writeln!(
            w,
            r#"  <rect x="{x}.5" y="{y}.5" width="20" height="14" rx="2" class="{class}"/>"#
        )
        .unwrap();
        writeln!(
            w,
            r#"  <text x="{}" y="{}" class="small">{text}</text>"#,
            x + 28,
            y + 11
        )
        .unwrap();
    }
    writeln!(w, "</svg>").unwrap();
    s
}

/// The figure of the wire lines, drawn from the snapshot files' names: a new snapshot redraws it.
#[test]
fn book_output_wire_lines() {
    at_repository_root();
    book_outputs::check("thermo/wire_lines.svg", &wire_lines_svg());
}

/// Line 1's generated client against firmware at w1.0: `calibrate`, marked `#[since = "w1.1"]`, is refused before
/// anything is sent; `read_once`, there from w1.0, is answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn book_output_since_refused() {
    let (shared, device) = thermo_devices::w1_0::start("thermo/book_since");
    let t = thermo::Thermo::config(|c| {
        c.in_process_path(device.path())
            .resolver(tests_common::resolver())
    })
    .connect()
    .await
    .expect("connects");
    let thermo::Thermo::V1(client) = &t else {
        panic!("a w1.0 device is on line 1");
    };
    let before = shared.lock().expect("not poisoned").requests;
    // --8<-- [start:since_refused]
    let offset = Fixed::<Kelvin, Centi, i16>::new(250);
    let e = client.calibrate(offset).call().await.unwrap_err();
    println!("calibrate: {e}");
    // --8<-- [end:since_refused]
    assert!(
        matches!(e, wire_weaver_client::Error::OlderProtocol { .. }),
        "{e:?}"
    );
    assert_eq!(
        shared.lock().expect("not poisoned").requests,
        before,
        "nothing sent"
    );
    let sample = client.read_once().call().await.expect("w1.0 has read_once");
    assert_eq!(sample.temp.raw(), 2150);
    book_outputs::check("thermo/since_refused.txt", &format!("calibrate: {e}\n"));
}
