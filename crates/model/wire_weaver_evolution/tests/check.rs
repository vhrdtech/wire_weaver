//! [Check] on throwaway API crates with a saved snapshot, as an API crate's own evolution test runs it.

use std::path::{Path, PathBuf};
use wire_weaver_evolution::snapshot_files::SNAPSHOTS_DIR;
use wire_weaver_evolution::{
    Change, Check, CrateCache, Outcome, RootsOutcome, Rule, SaveStatus, Saved, pins,
};

const API: &str = r#"
#[ww_api_root(wire = "w1.0")]
#[effect(edit)]
pub trait Api {
    fn led_on();
    fn led_off();
}

#[derive_shrink_wrap]
pub struct Status {
    pub on: bool,
}
"#;

/// A crate in a fresh directory, removed on drop.
struct TestCrate {
    dir: PathBuf,
}

impl TestCrate {
    fn new(name: &str) -> Self {
        // under the workspace, so the walker finds its Cargo.lock and [patch]es for git dependencies (exact_units)
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/ww_evolution_check_tests")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        TestCrate { dir }
    }

    fn write(&self, version: &str, lib_rs: &str) -> &Self {
        self.write_with_deps(version, lib_rs, "")
    }

    fn write_with_deps(&self, version: &str, lib_rs: &str, dependencies: &str) -> &Self {
        std::fs::write(
            self.dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"test_api\"\nversion = \"{version}\"\nedition = \"2024\"\npublish = false\n\n[dependencies]\n{dependencies}"
            ),
        )
        .unwrap();
        let lib_rs = format!("use ww_api::prelude::*;\n{lib_rs}");
        std::fs::write(self.dir.join("src/lib.rs"), lib_rs).unwrap();
        self
    }

    /// Saves a snapshot of the current source, as `ww api save` does.
    fn save(&self) -> &Self {
        let bundle = wire_weaver_core::load_crate(&self.dir).unwrap();
        let version = bundle.crate_version(0).unwrap();
        let dir = self.dir.join(SNAPSHOTS_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        let text = ww_snapshots::file::render_ron(&bundle).unwrap();
        std::fs::write(
            dir.join(format!("{}.ron", version.filename_friendly())),
            text,
        )
        .unwrap();
        self
    }

    /// A crate with several API roots (EVO-37): `roots` as `[package.metadata.wire_weaver.roots]`, `modules` as
    /// `src/<name>.rs`, each `pub mod` of `lib.rs`.
    fn write_roots(
        &self,
        version: &str,
        roots: &[(&str, &str)],
        modules: &[(&str, &str)],
    ) -> &Self {
        let roots: String = roots
            .iter()
            .map(|(root, wire)| format!("\"{root}\" = \"{wire}\"\n"))
            .collect();
        std::fs::write(
            self.dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"test_api\"\nversion = \"{version}\"\nedition = \"2024\"\npublish = false\n\n\
                 [package.metadata.wire_weaver.roots]\n{roots}\n[dependencies]\n"
            ),
        )
        .unwrap();
        let mut lib_rs = String::new();
        for (name, source) in modules {
            lib_rs.push_str(&format!("pub mod {name};\n"));
            let source = format!("use ww_api::prelude::*;\n{source}");
            std::fs::write(self.dir.join(format!("src/{name}.rs")), source).unwrap();
        }
        std::fs::write(self.dir.join("src/lib.rs"), lib_rs).unwrap();
        self
    }

    /// `src/<name>.rs`, for a `pub mod <name>;` of `lib.rs`.
    fn write_module(&self, name: &str, source: &str) -> &Self {
        let source = format!("use ww_api::prelude::*;\n{source}");
        std::fs::write(self.dir.join(format!("src/{name}.rs")), source).unwrap();
        self
    }

    fn snapshot(&self, file_name: &str) -> PathBuf {
        self.dir.join(SNAPSHOTS_DIR).join(file_name)
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TestCrate {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// [Check::save] of a crate with one snapshot (no `roots` table).
fn save_one(path: &Path, force: bool) -> Saved {
    let mut saved = Check::new(path).save(force).unwrap();
    assert_eq!(saved.len(), 1, "{saved:?}");
    saved.remove(0)
}

fn check(path: &Path, strict: bool) -> (Outcome, Result<String, String>) {
    let outcome = Check::new(path).strict(strict).run().unwrap();
    let verdict = outcome.verdict();
    (outcome, verdict)
}

#[test]
fn breaking_change_is_caught_with_rule_and_bump() {
    let c = TestCrate::new("breaking");
    c.write("0.1.0", API).save();
    let removed = API.replace("    fn led_off();\n", "");

    // changed without a bump: the released 0.1.0 never changes
    c.write("0.1.0", &removed);
    let (outcome, verdict) = check(c.path(), true);
    let Outcome::Compared(comparison) = &outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(comparison.report.change, Change::Breaking);
    assert_eq!(comparison.report.breaking[0].rule, Rule::Removed);
    let err = verdict.unwrap_err();
    for expected in [
        "breaking position (minor before 1.0, major after): 0.2.0 or later",
        "has a snapshot",
        "Bump `version` in",
        "to 0.2.0 or later",
        "ww api save",
    ] {
        assert!(err.contains(expected), "'{expected}' not in:\n{err}");
    }
    let report = outcome.to_string();
    for expected in [
        "Api::led_off removed",
        "rule: traits, resources and types are never removed",
        "docs/evolution/rules_api.md#adding-and-removing-resources",
    ] {
        assert!(report.contains(expected), "'{expected}' not in:\n{report}");
    }

    // a compatible bump is not enough
    c.write("0.1.1", &removed);
    let err = check(c.path(), true).1.unwrap_err();
    assert!(err.contains("0.2.0 or later"), "{err}");
    assert!(!err.contains("has a snapshot"), "{err}");

    // a wire break needs a new wire line too (EVO-27)
    c.write("0.2.0", &removed);
    let err = check(c.path(), true).1.unwrap_err();
    for expected in [
        "test_api wire w1.0 -> w1.0 has a wire break (Api::led_off removed), which needs a new wire line: w2.0 or later",
        "Bump the wire version in `#[ww_api_root(wire = ..)]` to w2.0 or later",
    ] {
        assert!(err.contains(expected), "'{expected}' not in:\n{err}");
    }
    assert!(!err.contains("0.2.0 or later"), "{err}");
    c.write(
        "0.2.0",
        &removed.replace("wire = \"w1.0\"", "wire = \"w2.0\""),
    );
    assert_eq!(check(c.path(), true).1.unwrap(), "version is bumped enough");
}

#[test]
fn compatible_change_with_its_bump_passes() {
    // the wire revision counts additions on its own, whatever the crate version (EVO-24)
    let added = API
        .replace(
            "    fn led_off();\n",
            "    fn led_off();\n    #[since = \"w1.1\"]\n    fn led_toggle();\n",
        )
        .replace("wire = \"w1.0\"", "wire = \"w1.1\"");

    // before 1.0 the compatible position is patch
    let c = TestCrate::new("compatible-0x");
    c.write("0.1.0", API).save();
    let added_0x = &added;
    c.write("0.1.0", added_0x);
    let err = check(c.path(), true).1.unwrap_err();
    assert!(
        err.contains("compatible position (patch before 1.0, minor after): 0.1.1 or later"),
        "{err}"
    );
    c.write("0.1.1", added_0x);
    let (outcome, ok) = check(c.path(), true);
    assert_eq!(ok.unwrap(), "version is bumped enough");
    let Outcome::Compared(comparison) = outcome else {
        panic!()
    };
    assert_eq!(comparison.report.change, Change::Compatible);
    assert!(comparison.report.warnings.is_empty(), "{comparison}");

    // after 1.0 it is minor
    let c = TestCrate::new("compatible-1x");
    c.write("1.0.0", API).save();
    let added_1x = &added;
    c.write("1.0.1", added_1x);
    let err = check(c.path(), true).1.unwrap_err();
    assert!(err.contains("1.1.0 or later"), "{err}");
    c.write("1.1.0", added_1x);
    assert_eq!(check(c.path(), true).1.unwrap(), "version is bumped enough");
    Check::new(c.path()).strict(true).assert();

    // nothing changed since the snapshot of the current version
    let c = TestCrate::new("unchanged");
    c.write("0.1.0", API).save();
    assert_eq!(check(c.path(), true).1.unwrap(), "no changes");
}

#[test]
fn missing_snapshot_fails_in_strict_mode() {
    let c = TestCrate::new("missing");
    c.write("0.1.0", API);
    let (outcome, verdict) = check(c.path(), true);
    assert!(matches!(outcome, Outcome::NoSnapshot(_)), "{outcome:?}");
    let err = verdict.unwrap_err();
    for expected in [
        "no snapshot of test_api 0.1.0 or earlier",
        "strict mode",
        "ww api save",
    ] {
        assert!(err.contains(expected), "'{expected}' not in:\n{err}");
    }
    // without strict mode it passes, saying that nothing was checked
    let ok = Check::new(c.path()).run().unwrap().verdict().unwrap();
    assert!(ok.contains("nothing to compare with"), "{ok}");
}

#[test]
#[should_panic(expected = "strict mode")]
fn assert_panics_in_strict_mode_without_snapshot() {
    let c = TestCrate::new("assert-missing");
    c.write("0.1.0", API);
    Check::new(c.path()).strict(true).assert();
}

fn check_current(path: &Path) -> (Outcome, Result<String, String>) {
    let outcome = Check::new(path).require_current(true).run().unwrap();
    let verdict = outcome.verdict();
    (outcome, verdict)
}

fn has_all(text: &str, expected: &[&str]) {
    for expected in expected {
        assert!(text.contains(expected), "'{expected}' not in:\n{text}");
    }
}

#[test]
fn require_current_fails_without_the_current_versions_snapshot() {
    let c = TestCrate::new("current-missing");
    c.write("0.1.0", API);
    let (outcome, verdict) = check_current(c.path());
    assert!(matches!(outcome, Outcome::NoSnapshot(_)), "{outcome:?}");
    has_all(
        &verdict.unwrap_err(),
        &[
            "no snapshot of test_api 0.1.0 in",
            "current version's snapshot is required",
            "just api-save",
            "WW_API_SAVE=1 cargo test --test evolution",
        ],
    );

    // the previous version's snapshot is not enough: 0.1.1 shipped without one is the gap this closes
    c.save();
    c.write("0.1.1", API);
    let err = check_current(c.path()).1.unwrap_err();
    has_all(
        &err,
        &[
            "no snapshot of test_api 0.1.1",
            "the previous one is",
            "test_api_0_1_0.ron",
            "just api-save",
        ],
    );
    // without require_current the same crate passes against 0.1.0
    assert_eq!(check(c.path(), true).1.unwrap(), "no changes");
}

#[test]
fn require_current_fails_when_source_changed_after_save() {
    let c = TestCrate::new("current-changed");
    c.write("0.1.0", API).save();
    c.write("0.1.1", API).save();
    assert_eq!(check_current(c.path()).1.unwrap(), "no changes");

    let added = API
        .replace(
            "    fn led_off();\n",
            "    fn led_off();\n    #[since = \"w1.1\"]\n    fn led_toggle();\n",
        )
        .replace("wire = \"w1.0\"", "wire = \"w1.1\"");
    c.write("0.1.1", &added);
    let (outcome, verdict) = check_current(c.path());
    let Outcome::Compared(comparison) = &outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(comparison.new_label, "source");
    assert!(comparison.old_path.ends_with("test_api_0_1_1.ron"));
    has_all(
        &verdict.unwrap_err(),
        &[
            "The source differs from",
            "test_api_0_1_1.ron, the snapshot of test_api 0.1.1",
            "If test_api 0.1.1 is not released yet, save it again with `just api-save`",
            "never changes",
        ],
    );

    // saved again, the snapshot of 0.1.1 is compared with 0.1.0's
    let saved = save_one(c.path(), false);
    assert_eq!(saved.status, SaveStatus::Refreshed);
    let (outcome, ok) = check_current(c.path());
    assert_eq!(ok.unwrap(), "version is bumped enough");
    let Outcome::Compared(comparison) = &outcome else {
        panic!("{outcome:?}")
    };
    assert!(comparison.old_path.ends_with("test_api_0_1_0.ron"));
    assert!(comparison.new_label.ends_with("test_api_0_1_1.ron"));
    assert_eq!(comparison.report.change, Change::Compatible);
}

#[test]
fn save_writes_only_the_current_version_and_refuses_a_bump_too_small() {
    let c = TestCrate::new("save");
    c.write("0.1.0", API);
    let saved = save_one(c.path(), false);
    assert_eq!(saved.status, SaveStatus::Saved);
    assert!(saved.previous.is_none());
    let released = std::fs::read_to_string(&saved.path).unwrap();
    assert_eq!(save_one(c.path(), false).status, SaveStatus::UpToDate);

    // breaking change with a patch bump: refused, nothing written
    let removed = API.replace("    fn led_off();\n", "");
    c.write("0.1.1", &removed);
    let err = Check::new(c.path()).save(false).unwrap_err();
    has_all(&err, &["0.2.0 or later", "Not saved", "Cargo.toml"]);
    let dir = c.path().join(SNAPSHOTS_DIR);
    assert!(!dir.join("test_api_0_1_1.ron").exists());
    // --force saves anyway
    assert_eq!(save_one(c.path(), true).status, SaveStatus::Saved);

    c.write("0.2.0", &removed);
    let saved = save_one(c.path(), false);
    assert_eq!(saved.status, SaveStatus::Saved);
    let (previous, report) = saved.previous.as_ref().unwrap();
    assert!(previous.ends_with("test_api_0_1_1.ron"), "{previous:?}");
    assert_eq!(report.change, Change::None);
    // older versions' snapshots are never written
    assert_eq!(
        std::fs::read_to_string(dir.join("test_api_0_1_0.ron")).unwrap(),
        released
    );
}

/// EVO-98: a save writes the index of `api_snapshots/`; a file copied in by hand fails the check until the next save,
/// and a directory without an index is no error.
#[test]
fn a_hand_copied_snapshot_fails_the_check_until_saved() {
    let c = TestCrate::new("index");
    c.write("0.1.0", API);
    // an older directory, saved without an index: no error
    c.save();
    assert!(Check::new(c.path()).run().is_ok());

    save_one(c.path(), false);
    let index = c.snapshot(ww_snapshots::index::INDEX_FILE);
    assert!(index.is_file(), "a save writes the index");
    assert!(Check::new(c.path()).run().is_ok());

    std::fs::write(c.snapshot("NOTES.md"), "copied in by hand").unwrap();
    let err = Check::new(c.path()).run().unwrap_err();
    has_all(&err, &["index.toml", "not listed: NOTES.md", "ww api save"]);

    assert_eq!(save_one(c.path(), false).status, SaveStatus::UpToDate);
    assert!(
        Check::new(c.path()).run().is_ok(),
        "saving writes the index again"
    );
}

#[test]
fn compatible_bump_with_current_snapshot_passes() {
    let c = TestCrate::new("current-compatible");
    c.write("1.0.0", API).save();
    let added = API
        .replace(
            "    fn led_off();\n",
            "    fn led_off();\n    #[since = \"w1.1\"]\n    fn led_toggle();\n",
        )
        .replace("wire = \"w1.0\"", "wire = \"w1.1\"");
    c.write("1.1.0", &added).save();
    let (outcome, ok) = check_current(c.path());
    assert_eq!(ok.unwrap(), "version is bumped enough");
    let Outcome::Compared(comparison) = outcome else {
        panic!()
    };
    assert_eq!(comparison.report.change, Change::Compatible);
    Check::new(c.path()).require_current(true).assert();

    // a snapshot of a version not bumped enough (saved with force) fails, naming the version to bump to
    c.write("1.1.1", &API.replace("    fn led_off();\n", ""))
        .save();
    let err = check_current(c.path()).1.unwrap_err();
    has_all(
        &err,
        &[
            "2.0.0 or later",
            "test_api_1_1_1.ron goes then, as test_api 1.1.1 was never released",
        ],
    );
}

fn unrecorded(outcome: &Outcome) -> Vec<String> {
    let Outcome::Compared(comparison) = outcome else {
        panic!("{outcome:?}")
    };
    comparison
        .report
        .unrecorded
        .iter()
        .map(|u| u.to_string())
        .collect()
}

#[test]
fn any_field_a_snapshot_lacks_is_not_recorded() {
    // a snapshot without fields of the model, as one saved before they were added: not a change, for any field
    let api = format!(
        "{API}\n#[derive_shrink_wrap(ww_repr = u4)]\npub enum Mode {{\n    Off,\n    On,\n}}\n"
    );
    let c = TestCrate::new("unrecorded-fields");
    c.write("0.1.0", &api).save();
    let path = c.path().join(SNAPSHOTS_DIR).join("test_api_0_1_0.ron");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut stripped = text.clone();
    for field in ["future_version", "instance_of"] {
        stripped = strip_field(&stripped, field);
    }
    assert_ne!(stripped, text);
    std::fs::write(&path, &stripped).unwrap();

    let (outcome, verdict) = check_current(c.path());
    verdict.unwrap_or_else(|e| panic!("{outcome}\n{e}"));
    let outcome = Check::new(c.path()).against(&path).run().unwrap();
    assert_eq!(outcome.verdict().unwrap(), "no changes", "{outcome}");
    assert_eq!(
        unrecorded(&outcome),
        [
            "ItemEnum::future_version",
            "ItemEnum::instance_of",
            "ItemStruct::instance_of"
        ]
    );

    // a real change is still one
    c.write("0.1.0", &api.replace("    On,\n", "    On,\n    Auto,\n"));
    let (outcome, verdict) = check_current(c.path());
    assert!(verdict.is_err(), "{outcome}");

    // saving it again records every field, and leaves an unchanged one up to date
    c.write("0.1.0", &api);
    let saved = save_one(c.path(), false);
    assert_eq!(saved.status, SaveStatus::Reformatted);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert_eq!(save_one(c.path(), false).status, SaveStatus::UpToDate);
}

/// TOOL-22: a plain integer field whose name ends in a known unit suffix is noted, never an error, and the note
/// names the `ww_si::Fixed` it could become and the name without its suffix; silenced per field by
/// `#[no_unit_hint]`.
#[test]
fn unit_suffix_hint_is_noted_and_silenced() {
    let api = r#"
#[derive_shrink_wrap]
pub struct SteerPoint {
    pub shared_us: u64,
}
"#;
    let c = TestCrate::new("unit-hint");
    c.write("0.1.0", api);
    let (outcome, _) = check(c.path(), false);
    let hints = outcome.hints();
    assert_eq!(hints.len(), 1, "{hints:?}");
    let hint = hints[0].to_string();
    for expected in [
        "SteerPoint::shared_us",
        "ww_si::Fixed<Second, Micro, u64>",
        "ww_si::Micros<u64>",
        "renamed to `shared`",
        "#[no_unit_hint]",
    ] {
        assert!(hint.contains(expected), "'{expected}' not in: {hint}");
    }
    assert!(outcome.to_string().contains(&hint));

    let silenced = api.replace(
        "    pub shared_us: u64,",
        "    #[no_unit_hint]\n    pub shared_us: u64,",
    );
    c.write("0.1.0", &silenced);
    let (outcome, _) = check(c.path(), false);
    assert!(outcome.hints().is_empty(), "{:?}", outcome.hints());
}

/// TOOL-22 also hints at a method argument and a property by name, silenced the same way: bare `#[no_unit_hint]`
/// on the method silences every argument, naming arguments silences only those.
#[test]
fn unit_suffix_hint_on_arguments_and_properties() {
    let api = r#"
#[ww_api_root(wire = "w1.0")]
#[effect(edit)]
pub trait Api {
    fn configure(timeout_ms: u32, retries: u8);
    property!(ro rate_hz: u32);
}
"#;
    let c = TestCrate::new("unit-hint-api");
    c.write("0.1.0", api);
    let (outcome, _) = check(c.path(), false);
    let names: Vec<_> = outcome.hints().iter().map(|h| h.item.clone()).collect();
    assert_eq!(names, vec!["configure::timeout_ms", "rate_hz"], "{names:?}");

    let silenced = api
        .replace(
            "    fn configure(timeout_ms: u32, retries: u8);",
            "    #[no_unit_hint]\n    fn configure(timeout_ms: u32, retries: u8);",
        )
        .replace(
            "    property!(ro rate_hz: u32);",
            "    #[no_unit_hint]\n    property!(ro rate_hz: u32);",
        );
    c.write("0.1.0", &silenced);
    let (outcome, _) = check(c.path(), false);
    assert!(outcome.hints().is_empty(), "{:?}", outcome.hints());
}

/// TOOL-22: a bare or empty `#[no_unit_hint]` is accepted either way (never an error from the walker), but shows up
/// in [Outcome::unreasoned] for `ww api check --strict` and [Check::assert] (with `strict(true)`) to refuse; a real
/// reason, bare-for-all-arguments or per-argument, clears it.
#[test]
fn bare_no_unit_hint_needs_a_reason_under_strict() {
    let api = r#"
#[derive_shrink_wrap]
pub struct SteerPoint {
    #[no_unit_hint]
    pub shared_us: u64,
}
"#;
    let c = TestCrate::new("unit-hint-bare");
    c.write("0.1.0", api);
    let (outcome, _) = check(c.path(), false);
    assert!(outcome.hints().is_empty(), "{:?}", outcome.hints());
    let unreasoned = outcome.unreasoned();
    assert_eq!(unreasoned.len(), 1, "{unreasoned:?}");
    assert_eq!(unreasoned[0].item, "SteerPoint::shared_us");
    assert!(unreasoned[0].to_string().contains("--strict"));

    let empty = api.replace(
        "    #[no_unit_hint]\n    pub shared_us: u64,",
        "    #[no_unit_hint = \"\"]\n    pub shared_us: u64,",
    );
    c.write("0.1.0", &empty);
    let (outcome, _) = check(c.path(), false);
    assert_eq!(outcome.unreasoned().len(), 1, "{:?}", outcome.unreasoned());

    let reasoned = api.replace(
        "    #[no_unit_hint]\n    pub shared_us: u64,",
        "    #[no_unit_hint = \"s is a slot letter here, not seconds\"]\n    pub shared_us: u64,",
    );
    c.write("0.1.0", &reasoned);
    let (outcome, _) = check(c.path(), false);
    assert!(
        outcome.unreasoned().is_empty(),
        "{:?}",
        outcome.unreasoned()
    );
}

/// Same for a method argument: bare-for-all or per-argument, named forms accept a reason too.
#[test]
fn bare_no_unit_hint_on_arguments_needs_a_reason_under_strict() {
    let api = r#"
#[ww_api_root(wire = "w1.0")]
#[effect(edit)]
pub trait Api {
    #[no_unit_hint(poll_hz)]
    fn configure(timeout_ms: u32, poll_hz: u32);
}
"#;
    let c = TestCrate::new("unit-hint-arg-bare");
    c.write("0.1.0", api);
    let (outcome, _) = check(c.path(), false);
    let unreasoned = outcome.unreasoned();
    assert_eq!(unreasoned.len(), 1, "{unreasoned:?}");
    assert_eq!(unreasoned[0].item, "configure::poll_hz");
    assert!(unreasoned[0].example.contains("poll_hz"));

    let reasoned = api.replace(
        "    #[no_unit_hint(poll_hz)]\n",
        "    #[no_unit_hint(poll_hz = \"a raw register value, not a frequency\")]\n",
    );
    c.write("0.1.0", &reasoned);
    let (outcome, _) = check(c.path(), false);
    assert!(
        outcome.unreasoned().is_empty(),
        "{:?}",
        outcome.unreasoned()
    );
}

/// [Check::assert] with `strict(true)` panics on an unreasoned `#[no_unit_hint]`, passes with a real reason.
#[test]
#[should_panic(expected = "--strict")]
fn assert_panics_under_strict_on_an_unreasoned_silence() {
    let api = r#"
#[derive_shrink_wrap]
pub struct SteerPoint {
    #[no_unit_hint]
    pub shared_us: u64,
}
"#;
    let c = TestCrate::new("unit-hint-assert");
    c.write("0.1.0", api).save();
    Check::new(c.path()).strict(true).assert();
}

/// `require_current` alone (the documented `tests/evolution.rs` template, `docs/evolution/checking_every_commit.md`)
/// does not need a reason: only `strict` opts into that, so external users copying the template aren't forced.
#[test]
fn require_current_alone_accepts_a_bare_no_unit_hint() {
    let api = r#"
#[derive_shrink_wrap]
pub struct SteerPoint {
    #[no_unit_hint]
    pub shared_us: u64,
}
"#;
    let c = TestCrate::new("unit-hint-require-current");
    c.write("0.1.0", api).save();
    // this is exactly what Check::assert does internally, without the strict-mode panic
    let outcome = Check::new(c.path()).require_current(true).run().unwrap();
    assert!(
        !outcome.unreasoned().is_empty(),
        "the violation is still found"
    );
    Check::new(c.path()).require_current(true).assert();
}

/// A tiny path-dependency crate with one struct, whose own version and `id` field type `write_dep` sets: a stand-in
/// for a `ww_stdlib` crate making a breaking change of its own (EVO-21, as `ww_board_info`'s `Rework` did, STD-98).
fn write_dep(name: &str, version: &str, id_ty: &str) -> PathBuf {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/ww_evolution_check_tests_dep")
        .join(format!("{name}-{version}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname = \"dep_api\"\nversion = \"{version}\"\nedition = \"2024\"\npublish = false\n"),
    )
    .unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        format!(
            "use ww_api::prelude::*;\n\n#[derive_shrink_wrap]\npub struct Shared {{\n    pub id: {id_ty},\n}}\n"
        ),
    )
    .unwrap();
    dir
}

/// EVO-21: `dep_api` (a stand-in for a `ww_stdlib` crate) bumps its own breaking position underneath an unchanged
/// API crate that uses its type in two different methods: the report groups both breaks under the one dependency
/// type that actually changed, instead of listing two unrelated-looking breaks.
#[test]
fn shared_dependency_type_is_named_once_for_every_item_it_reaches() {
    let api = r#"
use dep_api::Shared;

#[ww_api_root(wire = "w1.0")]
#[effect(edit)]
pub trait Api {
    fn one(s: Shared);
    fn two(s: Shared);
}
"#;
    let c = TestCrate::new("root-cause");
    let old_dep = write_dep("shared", "0.1.0", "u8");
    let deps = format!(
        "dep_api = {{ path = {:?} }}\n",
        old_dep.canonicalize().unwrap()
    );
    c.write_with_deps("0.1.0", api, &deps).save();

    let new_dep = write_dep("shared", "0.2.0", "u16");
    let deps = format!(
        "dep_api = {{ path = {:?} }}\n",
        new_dep.canonicalize().unwrap()
    );
    c.write_with_deps("0.1.0", api, &deps);

    let (outcome, verdict) = check(c.path(), true);
    assert!(verdict.is_err(), "{outcome}");
    let text = outcome.to_string();
    for expected in [
        "2 broken because type dep_api::Shared changed:",
        "breaking: Api::one:",
        "breaking: Api::two:",
    ] {
        assert!(text.contains(expected), "'{expected}' not in:\n{text}");
    }
}

/// `text` without `, field: <value>` anywhere, the value up to the next `,` or closing bracket at its depth.
fn strip_field(text: &str, field: &str) -> String {
    let needle = format!(", {field}: ");
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(&needle) {
        out.push_str(&rest[..at]);
        let value = &rest[at + needle.len()..];
        let mut depth = 0i32;
        let mut in_string = false;
        let end = value
            .char_indices()
            .find(|&(_, ch)| {
                match ch {
                    '"' => in_string = !in_string,
                    '(' | '[' if !in_string => depth += 1,
                    ')' | ']' if !in_string => depth -= 1,
                    _ => {}
                }
                !in_string && (depth < 0 || (depth == 0 && ch == ','))
            })
            .map(|(i, _)| i)
            .unwrap();
        rest = &value[end..];
    }
    out.push_str(rest);
    out
}

/// EVO-27: one check derives both bumps; each one not bumped enough is named with what to change, both at once when
/// both are missing, and the report says what is needed in `w2.3` form.
#[test]
fn both_bumps_named_in_the_verdict() {
    let c = TestCrate::new("both-bumps");
    c.write("0.1.0", API).save();
    // a trailing argument with a default: a new wire revision and a crate breaking bump
    let added = API.replace("fn led_on();", "fn led_on(brightness: Option<u8>);");

    c.write("0.1.1", &added);
    let (outcome, verdict) = check(c.path(), true);
    let err = verdict.unwrap_err();
    for expected in [
        "breaking position (minor before 1.0, major after): 0.2.0 or later",
        "test_api wire w1.0 -> w1.0 has Api::led_on: arguments added or removed at the end, which needs a new wire \
         revision: w1.1 or later",
        "Bump the wire version in `#[ww_api_root(wire = ..)]` to w1.1 or later",
        "docs/evolution/versions.md#the-wire-version",
    ] {
        assert!(err.contains(expected), "'{expected}' not in:\n{err}");
    }
    let report = outcome.to_string();
    let needs = "needs: wire w1.0 -> w1.1 or later (a new wire revision), crate 0.1.0 -> 0.2.0 or later (breaking \
                 position (minor before 1.0, major after))";
    assert!(report.contains(needs), "'{needs}' not in:\n{report}");

    // the crate bumped: only the wire is named
    c.write("0.2.0", &added);
    let err = check(c.path(), true).1.unwrap_err();
    assert!(!err.contains("0.2.0 or later"), "{err}");
    assert!(err.contains("w1.1 or later"), "{err}");

    // both bumped
    c.write(
        "0.2.0",
        &added.replace("wire = \"w1.0\"", "wire = \"w1.1\""),
    );
    assert_eq!(check(c.path(), true).1.unwrap(), "version is bumped enough");

    // saving refuses a wire version not bumped enough, like a crate version
    c.write("0.2.0", &added);
    let err = Check::new(c.path()).save(false).unwrap_err();
    assert!(
        err.contains(
            "Not saved: bump the wire version in `#[ww_api_root(wire = ..)]` to w1.1 or later"
        ),
        "{err}"
    );
}

/// EVO-27: a crate declares its wire version in `Cargo.toml` (EVO-26; API roots too since EVO-31), and the hint
/// says so: once for a crate without an API root, once for a bare `#[ww_api_root]`.
#[test]
fn wire_version_of_a_crate_without_root_is_bumped_in_cargo_toml() {
    wire_version_in_cargo_toml_is_bumped("manifest-wire", "#[ww_trait]");
    wire_version_in_cargo_toml_is_bumped("manifest-wire-root", "#[ww_api_root]");
}

fn wire_version_in_cargo_toml_is_bumped(name: &str, marker: &str) {
    let shared = r#"
#[ww_trait]
#[effect(edit)]
pub trait Shared {
    fn get() -> u8;
}
"#;
    let shared = shared.replace("#[ww_trait]", marker);
    let shared = shared.as_str();
    let c = TestCrate::new(name);
    let write = |version: &str, wire: &str, lib_rs: &str| {
        c.write(version, lib_rs);
        let manifest = c.path().join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let text = text.replace(
            "\n[dependencies]",
            &format!("\n[package.metadata.wire_weaver]\nwire = \"{wire}\"\n\n[dependencies]"),
        );
        std::fs::write(manifest, text).unwrap();
    };
    write("0.1.0", "w1.0", shared);
    c.save();
    let added = shared.replace("fn get() -> u8;", "fn get() -> u8;\n    fn set(v: u8);");
    write("0.1.1", "w1.0", &added);
    let err = check(c.path(), true).1.unwrap_err();
    for expected in [
        "test_api wire w1.0 -> w1.0 has Shared::set added, which needs a new wire revision: w1.1 or later",
        "Bump the wire version in `[package.metadata.wire_weaver] wire` of",
    ] {
        assert!(err.contains(expected), "'{expected}' not in:\n{err}");
    }
    write("0.1.1", "w1.1", &added);
    assert_eq!(check(c.path(), true).1.unwrap(), "version is bumped enough");
}

const COMMON: &str = r#"
#[derive_shrink_wrap]
pub struct Code(pub u16);

#[ww_trait]
#[effect(edit)]
pub trait Channel {
    fn read() -> Code;
}
"#;

const LINE_1: &str = r#"
use super::common::Code;
#[ww_api_root]
#[effect(edit)]
pub trait Api {
    fn read_once() -> Code;
    ww_impl!(channel: super::common::Channel);
}
"#;

const LINE_2: &str = r#"
use super::common::Code;
#[ww_api_root]
#[effect(edit)]
pub trait Api {
    fn read_once(average: u8) -> Code;
    ww_impl!(channel: super::common::Channel);
}
"#;

/// The names and statuses [Check::save] gave, by root.
fn saved_roots(path: &Path) -> Vec<(String, String, SaveStatus)> {
    Check::new(path)
        .save(false)
        .unwrap()
        .into_iter()
        .map(|s| {
            let file = s.path.file_name().unwrap().to_str().unwrap().to_string();
            (s.root.unwrap(), file, s.status)
        })
        .collect()
}

fn crate_version_in(path: &Path) -> String {
    let bundle = wire_weaver_evolution::snapshot_files::parse(path).unwrap();
    wire_weaver_evolution::snapshot_files::triplet(&bundle.ext_crates[0].version)
}

/// A crate with several roots (EVO-38): one snapshot per root and wire version, each holding its root and what it
/// reaches; a root that didn't change keeps its file and the crate version it was saved at, a changed one gets a new
/// file at its new wire version, checked against its previous one.
#[test]
fn snapshots_per_root() {
    let c = TestCrate::new("per_root");
    let roots = [("wire_v1::Api", "w1.0"), ("wire_v2::Api", "w2.0")];
    let modules = [("common", COMMON), ("wire_v1", LINE_1), ("wire_v2", LINE_2)];
    c.write_roots("0.1.0", &roots, &modules);
    let v1 = "test_api_0_1_0.wire_v1.Api@w1.0.ron";
    let v2 = "test_api_0_1_0.wire_v2.Api@w2.0.ron";
    assert_eq!(
        saved_roots(c.path()),
        [
            ("wire_v1::Api".into(), v1.into(), SaveStatus::Saved),
            ("wire_v2::Api".into(), v2.into(), SaveStatus::Saved),
        ]
    );
    let text = std::fs::read_to_string(c.snapshot(v2)).unwrap();
    assert!(
        text.starts_with("// test_api 0.1.0: API root wire_v2::Api at wire w2.0"),
        "{text}"
    );
    let bundle = wire_weaver_evolution::snapshot_files::parse(&c.snapshot(v2)).unwrap();
    assert_eq!(bundle.root.items.len(), 1);
    assert_eq!(bundle.wire, Some("w2.0".parse().unwrap()));
    let again = Check::new(c.path()).save(false).unwrap();
    assert!(again.iter().all(|s| s.status == SaveStatus::UpToDate));
    assert!(again.iter().all(|s| s.warnings.is_empty()), "{again:?}");
    // each root is checked against its own snapshot (EVO-39)
    let (outcome, verdict) = check(c.path(), true);
    assert_eq!(
        verdict.unwrap(),
        "`wire_v1::Api`: no changes; `wire_v2::Api`: no changes",
        "{outcome}"
    );

    // line 2 gets a method: a new revision of its line and a compatible crate bump; line 1 is unchanged and keeps
    // the file 0.1.0 saved
    let line_2b = LINE_2.replace("Channel);\n", "Channel);\n    fn stop();\n");
    let modules = [
        ("common", COMMON),
        ("wire_v1", LINE_1),
        ("wire_v2", &line_2b),
    ];
    let roots = [("wire_v1::Api", "w1.0"), ("wire_v2::Api", "w2.1")];
    c.write_roots("0.1.1", &roots, &modules);
    let saved = Check::new(c.path()).save(false).unwrap();
    assert_eq!(saved[0].status, SaveStatus::UpToDate);
    assert_eq!(
        saved[0].path,
        c.snapshot(v1),
        "an unchanged root keeps its file"
    );
    assert_eq!(saved[1].status, SaveStatus::Saved);
    let v2_1 = "test_api_0_1_1.wire_v2.Api@w2.1.ron";
    assert_eq!(saved[1].path, c.snapshot(v2_1));
    let (previous, report) = saved[1].previous.as_ref().unwrap();
    assert_eq!(previous, &c.snapshot(v2));
    assert_eq!(report.change, Change::Compatible);
    assert_eq!(crate_version_in(&c.snapshot(v2_1)), "0.1.1");
    assert!(!c.snapshot("test_api_0_1_1.wire_v1.Api@w1.0.ron").exists());

    // a doc comment on line 1: a compatible crate bump, no wire bump; a new file at 0.1.2, the released one of 0.1.0
    // never changes
    let line_1b = LINE_1.replace("#[ww_api_root]\n", "/// The first line.\n#[ww_api_root]\n");
    let modules = [
        ("common", COMMON),
        ("wire_v1", &line_1b),
        ("wire_v2", &line_2b),
    ];
    let released = std::fs::read_to_string(c.snapshot(v1)).unwrap();
    c.write_roots("0.1.2", &roots, &modules);
    let saved = saved_roots(c.path());
    let v1_2 = "test_api_0_1_2.wire_v1.Api@w1.0.ron";
    assert_eq!(saved[0].1, v1_2);
    assert_eq!(saved[0].2, SaveStatus::Saved);
    assert_eq!(saved[1].2, SaveStatus::UpToDate);
    assert_eq!(std::fs::read_to_string(c.snapshot(v1)).unwrap(), released);
    // the current version's own file is refreshed while it is worked on
    let line_1c = line_1b.replace("The first line.", "Line one.");
    let modules = [
        ("common", COMMON),
        ("wire_v1", &line_1c),
        ("wire_v2", &line_2b),
    ];
    c.write_roots("0.1.2", &roots, &modules);
    assert_eq!(
        saved_roots(c.path())[0],
        ("wire_v1::Api".into(), v1_2.into(), SaveStatus::Refreshed)
    );

    // line 2 breaks without a new line: refused, naming the root and its entry in the table, and nothing is written,
    // not even line 1's file
    let line_1d = line_1c.replace("Line one.", "Line 1.");
    let line_2c = line_2b.replace("    fn stop();\n", "");
    let modules = [
        ("common", COMMON),
        ("wire_v1", &line_1d),
        ("wire_v2", &line_2c),
    ];
    c.write_roots("0.2.0", &roots, &modules);
    let err = Check::new(c.path()).save(false).unwrap_err();
    for expected in [
        "API root `wire_v2::Api`",
        "`\"wire_v2::Api\"` of `[package.metadata.wire_weaver.roots]`",
        "w3.0",
    ] {
        assert!(err.contains(expected), "'{expected}' not in:\n{err}");
    }
    assert!(!c.snapshot("test_api_0_2_0.wire_v1.Api@w1.0.ron").exists());

    // an older crate version than a saved snapshot of the root is never saved
    c.write_roots(
        "0.1.0",
        &roots,
        &[
            ("common", COMMON),
            ("wire_v1", LINE_1),
            ("wire_v2", &line_2b),
        ],
    );
    let err = Check::new(c.path()).save(false).unwrap_err();
    assert!(err.contains("never written"), "{err}");
}

/// A crate that had one root and now has several (EVO-38): its whole-crate snapshots are the earlier snapshots of
/// the root on the same line with the same trait name.
#[test]
fn crate_snapshot_is_a_roots_previous_one() {
    let c = TestCrate::new("one_to_several");
    c.write("0.1.0", "#[ww_api_root(wire = \"w1.0\")] #[effect(edit)]\npub trait Api {\n    fn led_on();\n    fn led_off();\n}\n#[derive_shrink_wrap]\npub struct Unused { pub a: u8 }\n")
        .save();
    let line_1 = "#[ww_api_root] #[effect(edit)]\npub trait Api {\n    fn led_on();\n}\n";
    let line_2 = "#[ww_api_root] #[effect(edit)]\npub trait Api {\n    fn blink();\n}\n";
    let roots = [("wire_v1::Api", "w1.0"), ("wire_v2::Api", "w2.0")];
    c.write_roots("0.2.0", &roots, &[("wire_v1", line_1), ("wire_v2", line_2)]);
    // `led_off` removed from line 1 without a new line; `Unused`, which no root reaches, is not compared
    let err = Check::new(c.path()).save(false).unwrap_err();
    assert!(err.contains("API root `wire_v1::Api`"), "{err}");
    assert!(err.contains("led_off"), "{err}");
    assert!(!err.contains("Unused"), "{err}");

    let line_1 =
        "#[ww_api_root] #[effect(edit)]\npub trait Api {\n    fn led_on();\n    fn led_off();\n}\n";
    c.write_roots("0.2.0", &roots, &[("wire_v1", line_1), ("wire_v2", line_2)]);
    let saved = Check::new(c.path()).save(false).unwrap();
    // line 1 is what 0.1.0 saved as the whole crate: that file stays its latest snapshot
    assert_eq!(saved[0].status, SaveStatus::UpToDate);
    assert_eq!(saved[0].path, c.snapshot("test_api_0_1_0.ron"));
    let (previous, report) = saved[0].previous.as_ref().unwrap();
    assert_eq!(previous, &c.snapshot("test_api_0_1_0.ron"));
    assert_eq!(report.change, Change::None);
    assert!(saved[0].warnings.is_empty(), "{:?}", saved[0].warnings);
    // line 2 has no earlier snapshot: the crate's was on line 1, which the warning says
    assert_eq!(saved[1].status, SaveStatus::Saved);
    assert!(saved[1].previous.is_none());
    let [warning] = saved[1].warnings.as_slice() else {
        panic!("{:?}", saved[1].warnings);
    };
    for expected in [
        "API root `wire_v2::Api` has no earlier snapshot",
        "on line 2 with a root trait `Api`",
        "test_api_0_1_0.ron (whole crate, w1.0, traits `Api`)",
    ] {
        assert!(
            warning.contains(expected),
            "'{expected}' not in:\n{warning}"
        );
    }
}

/// A root renamed as it moved into its module matches no earlier snapshot by name: it is saved with a warning naming
/// what was looked for and what is there, not silently unchecked (EVO-38).
#[test]
fn renamed_root_is_saved_with_a_warning() {
    let c = TestCrate::new("renamed_root");
    c.write(
        "0.1.0",
        "#[ww_api_root(wire = \"w1.0\")] #[effect(edit)]\npub trait Api {\n    fn led_on();\n}\n",
    )
    .save();
    let line_1 = "#[ww_api_root] #[effect(edit)]\npub trait Led {\n    fn led_on();\n}\n";
    c.write_roots("0.2.0", &[("wire_v1::Led", "w1.0")], &[("wire_v1", line_1)]);
    let saved = save_one(c.path(), false);
    assert_eq!(saved.status, SaveStatus::Saved);
    assert!(saved.previous.is_none());
    let [warning] = saved.warnings.as_slice() else {
        panic!("{:?}", saved.warnings);
    };
    for expected in [
        "API root `wire_v1::Led` has no earlier snapshot, so it is saved unchecked",
        "test_api_*.wire_v1.Led@w*.ron",
        "with a root trait `Led`",
        "traits `Api`",
    ] {
        assert!(
            warning.contains(expected),
            "'{expected}' not in:\n{warning}"
        );
    }
    // still unchecked while 0.2.0 is worked on; the next version is checked against its own file, and isn't warned
    assert_eq!(save_one(c.path(), false).warnings.len(), 1);
    let line_1 =
        "/// Docs.\n#[ww_api_root]\n#[effect(edit)]\npub trait Led {\n    fn led_on();\n}\n";
    c.write_roots("0.2.1", &[("wire_v1::Led", "w1.0")], &[("wire_v1", line_1)]);
    let saved = save_one(c.path(), false);
    assert!(saved.warnings.is_empty(), "{:?}", saved.warnings);
    assert!(saved.previous.is_some());
}

/// w0, the design line (EVO-41): `save` keeps a preliminary snapshot and refreshes it in place without a bump, a
/// difference against an earlier version's snapshot is information, one against the crate's own version's snapshot
/// fails until it is saved again, and the move to w1.0 is checked against the last w0 snapshot.
#[test]
fn design_line_keeps_a_preliminary_snapshot() {
    let design = API.replace("wire = \"w1.0\"", "wire = \"w0.3\"");
    let c = TestCrate::new("design_line");
    c.write("0.1.0", &design);

    // nothing saved yet: strict passes, require_current asks for the snapshot
    let outcome = Check::new(c.path()).strict(true).run().unwrap();
    assert!(matches!(&outcome, Outcome::NoSnapshot(n) if n.design_line));
    has_all(
        &outcome.verdict().unwrap(),
        &[
            "w0 is the design line",
            "`ww api save` keeps a preliminary one",
        ],
    );
    let (outcome, verdict) = check_current(c.path());
    assert!(matches!(&outcome, Outcome::NoSnapshot(n) if n.design_line));
    has_all(
        &verdict.unwrap_err(),
        &["no snapshot of test_api 0.1.0", "Save it with"],
    );

    let saved = save_one(c.path(), false);
    assert_eq!(saved.status, SaveStatus::Saved);
    assert!(
        saved.warnings.is_empty(),
        "a test crate: {:?}",
        saved.warnings
    );
    let snapshot = c.snapshot("test_api_0_1_0.ron");
    assert!(snapshot.exists());
    Check::new(c.path()).require_current(true).assert();

    // a break against the crate's own version's snapshot: the snapshot is stale, in every mode
    c.write("0.1.0", &design.replace("    fn led_off();\n", ""));
    for check in [
        Check::new(c.path()),
        Check::new(c.path()).strict(true),
        Check::new(c.path()).require_current(true),
    ] {
        let outcome = check.run().unwrap();
        let Outcome::Compared(comparison) = &outcome else {
            panic!("{outcome:?}")
        };
        assert!(comparison.design_line && comparison.stale);
        has_all(
            &outcome.verdict().unwrap_err(),
            &[
                "the source differs from",
                "the snapshot of test_api 0.1.0 on w0.3, the design line",
                "Save it again with",
                "no bump is needed",
            ],
        );
    }
    // named with `against`, the same difference is information
    let outcome = Check::new(c.path()).against(&snapshot).run().unwrap();
    let Outcome::Compared(comparison) = &outcome else {
        panic!("{outcome:?}")
    };
    assert!(comparison.design_line && !comparison.stale);
    assert_eq!(comparison.report.change, Change::Breaking);
    assert!(
        comparison
            .report
            .required()
            .contains("wire w0.3 (the design line: no wire bump)"),
        "{}",
        comparison.report.required()
    );
    has_all(
        &outcome.verdict().unwrap(),
        &[
            "w0.3 is the design line",
            "the differences above are information",
        ],
    );

    // saving again replaces the snapshot, with no bump and no --force
    let saved = save_one(c.path(), false);
    assert_eq!(saved.status, SaveStatus::Refreshed);
    assert_eq!(check_current(c.path()).1.unwrap(), "no changes");

    // a patch version with another break: saved without a bump, the break against 0.1.0 is information
    c.write(
        "0.1.1",
        &design
            .replace("    fn led_off();\n", "")
            .replace("    fn led_on();\n", "    fn led_on(on: bool);\n"),
    );
    let saved = save_one(c.path(), false);
    assert_eq!(saved.status, SaveStatus::Saved);
    let (_, report) = saved.previous.expect("compared with 0.1.0");
    assert_eq!(report.change, Change::Breaking);
    has_all(
        &check_current(c.path()).1.unwrap(),
        &[
            "w0.3 is the design line",
            "the differences above are information",
        ],
    );

    // the first release: w1.0, compared with the last w0 snapshot
    c.write(
        "1.0.0",
        &design
            .replace("    fn led_off();\n", "")
            .replace("    fn led_on();\n", "    fn led_on(on: bool);\n")
            .replace("wire = \"w0.3\"", "wire = \"w1.0\""),
    );
    let saved = save_one(c.path(), false);
    assert_eq!(saved.status, SaveStatus::Saved);
    assert!(c.snapshot("test_api_1_0_0.ron").exists());
    assert!(check_current(c.path()).1.is_ok());
}

/// A crate that can be published with its root on w0 (EVO-41): `ww api check` and `ww api save` warn, the verdict
/// passes and the snapshot is saved.
#[test]
fn design_line_in_a_publishable_crate_warns() {
    let c = TestCrate::new("design_line_publishable");
    std::fs::write(
        c.path().join("Cargo.toml"),
        "[package]\nname = \"test_api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
         [package.metadata.wire_weaver]\nwire = \"w0.0\"\n\n[dependencies]\n",
    )
    .unwrap();
    std::fs::write(
        c.path().join("src/lib.rs"),
        "use ww_api::prelude::*;\n#[ww_api_root] #[effect(edit)]\npub trait Api {\n    fn led_on();\n}\n",
    )
    .unwrap();
    let outcome = Check::new(c.path()).strict(true).run().unwrap();
    assert!(outcome.verdict().is_ok());
    let [warning] = outcome.warnings() else {
        panic!("{:?}", outcome.warnings())
    };
    has_all(
        warning,
        &[
            "test_api can be published",
            "w0.0, the design line",
            "move it to w1.0 before publishing",
        ],
    );
    assert!(
        outcome
            .to_string()
            .contains("warning: test_api can be published")
    );
    let saved = save_one(c.path(), false);
    assert_eq!(saved.status, SaveStatus::Saved);
    assert_eq!(saved.warnings.len(), 1, "{:?}", saved.warnings);
}

/// [API] with a settings group `User` (EVO-87): its attributes and fields.
fn with_settings(api: &str, group_attrs: &str, fields: &str) -> String {
    format!(
        "{api}\n#[derive(ww_settings::Settings, Clone)]\n{group_attrs}\npub struct User {{\n{fields}}}\n"
    )
}

const LED: &str = "    #[setting(slot = 1, default = false)]\n    pub led: bool,\n";

/// A settings slot broken on w1 (EVO-87): the verdict fails and `save` refuses, whatever the version; `--force` saves.
#[test]
fn settings_slot_breaks_refuse_a_save() {
    let c = TestCrate::new("settings_slot_save");
    c.write("0.1.0", &with_settings(API, "#[settings(retired(3))]", LED));
    assert_eq!(save_one(c.path(), false).status, SaveStatus::Saved);
    c.write("0.2.0", &with_settings(API, "#[settings(retired(3))]", ""));
    let (outcome, verdict) = check(c.path(), false);
    has_all(
        &verdict.unwrap_err(),
        &[
            "settings User: slot 1 (led) removed without retiring its slot",
            "No version bump fixes a settings slot",
        ],
    );
    assert!(
        outcome
            .to_string()
            .contains("\n  settings: settings User: slot 1 (led)")
    );
    let refused = Check::new(c.path()).save(false).unwrap_err();
    has_all(
        &refused,
        &["Not saved: no version bump fixes a settings slot"],
    );
    assert_eq!(save_one(c.path(), true).status, SaveStatus::Saved);
}

/// Settings groups on w0 (EVO-87): `check` and `save` both refuse the crate, naming the groups, the rule and the fix.
#[test]
fn settings_groups_on_the_design_line_are_refused() {
    let design = API.replace("wire = \"w1.0\"", "wire = \"w0.3\"");
    let c = TestCrate::new("settings_design_line");
    c.write(
        "0.1.0",
        &with_settings(&design, "#[settings(retired(3))]", LED),
    );
    let expected = [
        "test_api has settings groups (User) on w0.3, the design line, which is for calls only",
        "#[derive(Settings)] refuses to compile it",
        "Declare `wire = \"w1.0\"`",
        "docs/evolution/versions.md#calls-and-stored-values",
    ];
    has_all(&Check::new(c.path()).save(false).unwrap_err(), &expected);
    has_all(&Check::new(c.path()).save(true).unwrap_err(), &expected);
    has_all(&Check::new(c.path()).run().unwrap_err(), &expected);
    // the same crate on w1.0 saves
    c.write("0.1.0", &with_settings(API, "#[settings(retired(3))]", LED));
    assert_eq!(save_one(c.path(), false).status, SaveStatus::Saved);
}

/// A w0 root next to a released one in one crate (EVO-41): both get a snapshot, and breaks on the w0 root are
/// information until its snapshot of the crate's version is stale.
#[test]
fn design_line_root_keeps_a_preliminary_snapshot() {
    let c = TestCrate::new("design_line_root");
    let roots = [("wire_v1::Api", "w1.0"), ("wire_v2::Api", "w0.0")];
    let modules = [("common", COMMON), ("wire_v1", LINE_1), ("wire_v2", LINE_2)];
    c.write_roots("0.1.0", &roots, &modules);
    assert_eq!(
        saved_roots(c.path()),
        [
            (
                "wire_v1::Api".into(),
                "test_api_0_1_0.wire_v1.Api@w1.0.ron".into(),
                SaveStatus::Saved
            ),
            (
                "wire_v2::Api".into(),
                "test_api_0_1_0.wire_v2.Api@w0.0.ron".into(),
                SaveStatus::Saved
            ),
        ]
    );
    let (outcome, verdict) = check_current(c.path());
    let ok = verdict.unwrap_or_else(|e| panic!("{outcome}\n{e}"));
    has_all(
        &ok,
        &["`wire_v1::Api`: no changes", "`wire_v2::Api`: no changes"],
    );

    // a break on the w0 root at the same crate version: its snapshot is stale
    let line_2b = LINE_2.replace("    fn read_once(average: u8) -> Code;\n", "");
    let modules = [
        ("common", COMMON),
        ("wire_v1", LINE_1),
        ("wire_v2", &line_2b),
    ];
    c.write_roots("0.1.0", &roots, &modules);
    let (outcome, verdict) = check_current(c.path());
    assert!(matches!(&roots_of(&outcome).roots[1].outcome, Outcome::Compared(c) if c.stale));
    has_all(
        &verdict.unwrap_err(),
        &[
            "API root `wire_v2::Api` (w0.0)",
            "on w0.0, the design line",
            "Save it again with",
        ],
    );
    // saved again without a bump
    let saved = saved_roots(c.path());
    assert_eq!(saved[1].2, SaveStatus::Refreshed, "{saved:?}");
    assert!(check_current(c.path()).1.is_ok());
}

/// The roots of a crate with several, as [Check::run] found them.
fn roots_of(outcome: &Outcome) -> &RootsOutcome {
    match outcome {
        Outcome::Roots(roots) => roots,
        other => panic!("not checked per root: {other}"),
    }
}

/// The modules of [checker_per_root]'s crate, line 1's and line 2's root with `extra` added to the shared `Channel`.
fn per_root_modules(common_extra: &str) -> Vec<(&'static str, String)> {
    let common = COMMON.replace(
        "    fn read() -> Code;\n",
        &format!("    fn read() -> Code;\n{common_extra}"),
    );
    vec![
        ("common", common),
        ("wire_v1", LINE_1.to_string()),
        ("wire_v2", LINE_2.to_string()),
    ]
}

fn write_per_root(c: &TestCrate, version: &str, wires: [&str; 2], modules: &[(&str, String)]) {
    let roots = [("wire_v1::Api", wires[0]), ("wire_v2::Api", wires[1])];
    let modules: Vec<(&str, &str)> = modules.iter().map(|(n, s)| (*n, s.as_str())).collect();
    c.write_roots(version, &roots, &modules);
}

/// A crate with several roots is checked per root (EVO-39): each against its own latest snapshot, `#[since]` and the
/// wire version on each line, a shared type that changed named with every root it changed on, the crate version
/// the largest any root needs.
#[test]
fn checker_per_root() {
    let c = TestCrate::new("checker_per_root");
    write_per_root(&c, "0.1.0", ["w1.0", "w2.0"], &per_root_modules(""));
    Check::new(c.path()).save(false).unwrap();
    let (outcome, verdict) = check_current(c.path());
    assert!(verdict.is_ok(), "{outcome}\n{verdict:?}");
    assert_eq!(roots_of(&outcome).roots.len(), 2);

    // a method of the shared sub-trait, with a revision per line: a new revision of each, a compatible crate bump
    let reset = "    #[since = \"w1.1, w2.1\"]\n    fn reset();\n";
    write_per_root(&c, "0.1.1", ["w1.1", "w2.0"], &per_root_modules(reset));
    let (outcome, verdict) = check(c.path(), true);
    let err = verdict.unwrap_err();
    has_all(
        &err,
        &[
            "API root `wire_v2::Api` (w2.0): test_api wire w2.0 -> w2.0 has",
            "Channel::reset has #[since = \"w2.1\"], newer than the API's wire version w2.0",
            "`\"wire_v2::Api\"` of `[package.metadata.wire_weaver.roots]`",
        ],
    );
    assert!(!err.contains("wire_v1::Api"), "{err}");
    let roots = roots_of(&outcome);
    assert_eq!(roots.shared.len(), 1, "{outcome}");
    assert_eq!(
        roots.shared[0].to_string(),
        "shared `common::Channel` changed on `wire_v1::Api` (w1.1), `wire_v2::Api` (w2.0)"
    );
    // the `#[since]` of each line is checked against that line's revision
    let early = "    #[since = \"w1.0, w2.1\"]\n    fn reset();\n";
    write_per_root(&c, "0.1.1", ["w1.1", "w2.1"], &per_root_modules(early));
    let (outcome, verdict) = check(c.path(), true);
    assert!(verdict.is_ok(), "{verdict:?}");
    let text = outcome.to_string();
    let line_2 = text.find("API root `wire_v2::Api`").unwrap();
    let warning = text
        .find("warning: Channel::reset is added with #[since = \"w1.0\"], expected #[since = \"w1.1\"]")
        .unwrap_or_else(|| panic!("{text}"));
    assert!(warning < line_2, "under line 1:\n{text}");
    assert!(!text[line_2..].contains("warning"), "{text}");
    write_per_root(&c, "0.1.1", ["w1.1", "w2.1"], &per_root_modules(reset));
    let (outcome, verdict) = check(c.path(), true);
    assert_eq!(
        verdict.unwrap(),
        "`wire_v1::Api`: version is bumped enough; `wire_v2::Api`: version is bumped enough",
        "{outcome}"
    );
    assert_eq!(
        roots_of(&outcome)
            .minimal_version()
            .map(|v| wire_weaver_evolution::snapshot_files::triplet(&v)),
        Some("0.1.1".to_string())
    );

    // a shared type changed on the wire: both lines need a new one, the crate a breaking bump, the largest
    let wider = per_root_modules(reset)
        .into_iter()
        .map(|(n, s)| {
            (
                n,
                s.replace("pub struct Code(pub u16);", "pub struct Code(pub u32);"),
            )
        })
        .collect::<Vec<_>>();
    write_per_root(&c, "0.1.2", ["w1.1", "w2.1"], &wider);
    let (outcome, verdict) = check(c.path(), true);
    let err = verdict.unwrap_err();
    has_all(
        &err,
        &[
            "API root `wire_v1::Api` (w1.1)",
            "API root `wire_v2::Api` (w2.1)",
            "0.2.0 or later",
            "w2.0 or later",
            "w3.0 or later",
        ],
    );
    let text = outcome.to_string();
    has_all(
        &text,
        &[
            "shared `common::Code` changed on `wire_v1::Api` (w1.1), `wire_v2::Api` (w2.1)",
            "crate: 0.2.0 or later, the largest its roots need",
        ],
    );
}

/// Two roots that each reach a trait of one name, line 1 its own `wire_v1::Channel` and line 2 `common::Channel`,
/// don't share it: a change to `common::Channel` is line 2's only, and nothing is named shared (EVO-42, found when
/// the bench's API moved into one crate). The API model names a trait by crate and name, so the walker notes the
/// module of each.
#[test]
fn same_name_in_two_modules_is_not_shared() {
    let c = TestCrate::new("same_name_in_two_modules");
    let modules = |common_extra: &str, own_extra: &str| {
        let own_channel = LINE_1.replace("super::common::Channel", "Channel")
            + &format!(
                "\n#[ww_trait] #[effect(edit)]\npub trait Channel {{\n    fn read() -> Code;\n{own_extra}}}\n"
            );
        let mut m = per_root_modules(common_extra);
        m[1].1 = own_channel;
        m
    };
    write_per_root(&c, "0.1.0", ["w1.0", "w2.0"], &modules("", ""));
    Check::new(c.path()).save(false).unwrap();

    // `common::Channel` changed: line 2's only
    let reset = "    #[since = \"w2.1\"]\n    fn reset();\n";
    write_per_root(&c, "0.1.1", ["w1.0", "w2.1"], &modules(reset, ""));
    let (outcome, verdict) = check(c.path(), true);
    assert!(verdict.is_ok(), "{outcome}\n{verdict:?}");
    assert!(roots_of(&outcome).shared.is_empty(), "{outcome}");
    let text = outcome.to_string();
    let line_2 = text.find("API root `wire_v2::Api`").unwrap();
    assert!(
        !text[..line_2].contains("reset"),
        "line 1 has its own Channel:\n{text}"
    );
    Check::new(c.path()).save(false).unwrap();

    // and the other way round: `wire_v1::Channel` changed, line 1's only
    let calibrate = "    #[since = \"w1.1\"]\n    fn calibrate();\n";
    write_per_root(&c, "0.1.2", ["w1.1", "w2.1"], &modules(reset, calibrate));
    let (outcome, verdict) = check(c.path(), true);
    assert!(verdict.is_ok(), "{outcome}\n{verdict:?}");
    assert!(roots_of(&outcome).shared.is_empty(), "{outcome}");
    let text = outcome.to_string();
    let line_2 = text.find("API root `wire_v2::Api`").unwrap();
    assert!(text[..line_2].contains("calibrate"), "{text}");
    assert!(
        !text[line_2..].contains("calibrate"),
        "line 2 reaches common::Channel only:\n{text}"
    );
}

/// Two types of one name in two modules, both reached by one root (API-46), are two types to the checker too: a
/// change to `other::Point` is reported as that type's, `geometry::Point` is left alone (EVO-42).
#[test]
fn two_types_of_one_name_in_one_root() {
    for (changed, unchanged) in [("other", "geometry"), ("geometry", "other")] {
        let c = TestCrate::new(&format!("two_types_of_one_name_{changed}"));
        let write = |version: &str, wire: &str, ty: &str| {
            let point = |module: &str, field: &str| {
                let ty = if module == changed { ty } else { "u8" };
                format!("#[derive_shrink_wrap]\npub struct Point {{\n    pub {field}: {ty},\n}}\n")
            };
            let root = "#[ww_api_root] #[effect(edit)]\npub trait Api {\n    fn flat() -> super::geometry::Point;\n    \
                        fn high() -> super::other::Point;\n}\n";
            let (geometry, other) = (point("geometry", "x"), point("other", "z"));
            let modules = [
                ("geometry", geometry.as_str()),
                ("other", other.as_str()),
                ("wire_v1", root),
            ];
            c.write_roots(version, &[("wire_v1::Api", wire)], &modules);
        };
        write("0.1.0", "w1.0", "u8");
        Check::new(c.path()).save(false).unwrap();
        let (outcome, verdict) = check(c.path(), true);
        assert!(verdict.is_ok(), "{outcome}\n{verdict:?}");

        write("0.2.0", "w2.0", "u16");
        let (outcome, _) = check(c.path(), false);
        let text = outcome.to_string();
        assert!(
            text.contains(&format!("type test_api::{changed}::Point changed")),
            "{text}"
        );
        assert!(!text.contains(&format!("{unchanged}::Point")), "{text}");
    }
}

/// A root that was saved before and that the crate no longer lists is a line leaving the crate: a breaking crate
/// bump, recorded by [Check::save] so the next version isn't asked again (EVO-39).
#[test]
fn removed_root_needs_a_breaking_bump() {
    let c = TestCrate::new("removed_root");
    write_per_root(&c, "0.1.0", ["w1.0", "w2.0"], &per_root_modules(""));
    Check::new(c.path()).save(false).unwrap();
    let only_2 = |version: &str| {
        c.write_roots(
            version,
            &[("wire_v2::Api", "w2.0")],
            &[("common", COMMON), ("wire_v2", LINE_2)],
        );
    };
    only_2("0.1.1");
    let err = check(c.path(), false).1.unwrap_err();
    has_all(
        &err,
        &[
            "API root `wire_v1::Api` is removed (its last snapshot is",
            "test_api_0_1_0.wire_v1.Api@w1.0.ron",
            "test_api 0.1.0 -> 0.2.0 or later",
        ],
    );
    let err = Check::new(c.path()).save(false).unwrap_err();
    assert!(err.contains("Not saved: bump `version`"), "{err}");

    only_2("0.2.0");
    let (outcome, verdict) = check(c.path(), false);
    assert_eq!(
        verdict.unwrap(),
        "`wire_v2::Api`: no changes; `wire_v1::Api`: removed, version is bumped enough",
        "{outcome}"
    );
    // the evolution test wants it recorded
    let err = check_current(c.path()).1.unwrap_err();
    assert!(err.contains("the removal is not recorded"), "{err}");
    let saved = Check::new(c.path()).save(false).unwrap();
    let removed = saved
        .iter()
        .find(|s| s.status == SaveStatus::Removed)
        .unwrap_or_else(|| panic!("{saved:?}"));
    assert_eq!(removed.root.as_deref(), Some("wire_v1::Api"));
    let record = c.snapshot("test_api_0_2_0.wire_v1.Api@w1.0.removed");
    assert_eq!(removed.path, record);
    let text = std::fs::read_to_string(&record).unwrap();
    assert!(text.contains("API root wire_v1::Api removed"), "{text}");
    let (outcome, verdict) = check_current(c.path());
    assert!(verdict.is_ok(), "{outcome}\n{verdict:?}");
    // recorded once: the next version is not asked again, and saving again writes nothing
    only_2("0.2.1");
    assert!(check(c.path(), false).1.is_ok());
    let saved = Check::new(c.path()).save(false).unwrap();
    assert!(
        saved.iter().all(|s| s.status == SaveStatus::UpToDate),
        "{saved:?}"
    );
}

/// A root whose latest snapshot is older than the crate version, which saved other roots: that snapshot stands for
/// the crate's version, so a change to the root after the save needs a new version, as for a whole crate (EVO-39).
#[test]
fn unchanged_roots_snapshot_stands_for_the_saved_version() {
    let c = TestCrate::new("stands_for");
    write_per_root(&c, "0.1.0", ["w1.0", "w2.0"], &per_root_modules(""));
    Check::new(c.path()).save(false).unwrap();
    // 0.1.1 changes only line 2, and is saved
    let mut modules = per_root_modules("");
    modules[2].1 = LINE_2.replace(
        "Channel);\n",
        "Channel);\n    #[since = \"w2.1\"]\n    fn stop();\n",
    );
    write_per_root(&c, "0.1.1", ["w1.0", "w2.1"], &modules);
    Check::new(c.path()).save(false).unwrap();
    assert!(check_current(c.path()).1.is_ok());
    // then line 1 gets a doc comment without a new version
    modules[1].1 = LINE_1.replace("#[ww_api_root]\n", "/// Line 1.\n#[ww_api_root]\n");
    write_per_root(&c, "0.1.1", ["w1.0", "w2.1"], &modules);
    let err = check(c.path(), false).1.unwrap_err();
    has_all(
        &err,
        &[
            "API root `wire_v1::Api` (w1.0)",
            "test_api 0.1.1 has snapshots, saved with this root unchanged since 0.1.0",
            "test_api_0_1_0.wire_v1.Api@w1.0.ron",
        ],
    );
    let err = check_current(c.path()).1.unwrap_err();
    has_all(
        &err,
        &[
            "The source differs from",
            "(unchanged since 0.1.0, so no file of its own)",
        ],
    );
    // a root's snapshot file is compared with the previous one of the same root, `--against` takes a root's file
    let v2 = c.snapshot("test_api_0_1_1.wire_v2.Api@w2.1.ron");
    let outcome = Check::new(&v2).run().unwrap();
    let Outcome::Compared(compared) = &outcome else {
        panic!("{outcome}");
    };
    assert_eq!(
        compared.old_path,
        c.snapshot("test_api_0_1_0.wire_v2.Api@w2.0.ron")
    );
    assert_eq!(compared.report.change, Change::Compatible);
    let outcome = Check::new(c.path()).against(&v2).run().unwrap();
    let roots = roots_of(&outcome);
    assert_eq!(roots.roots.len(), 1);
    assert_eq!(roots.roots[0].root, "wire_v2::Api");
    let err = Check::new(c.path())
        .against(
            c.snapshot("test_api_0_1_0.wire_v1.Api@w1.0.ron")
                .with_extension("x"),
        )
        .run()
        .unwrap_err();
    assert!(
        err.contains("compare one of them with a snapshot of that root"),
        "{err}"
    );
}

/// A root shipped by 0.1.0, changed and saved by 0.1.1, then removed while 0.1.1 is worked on (EVO-39): `run` and
/// `save` agree that the removal needs a breaking bump of 0.1.0, the last version that shipped it, and once recorded
/// the removal is recognised, so saving again writes nothing and the evolution test passes.
#[test]
fn removal_of_a_root_saved_by_the_current_version() {
    let c = TestCrate::new("removed_after_save");
    write_per_root(&c, "0.1.0", ["w1.0", "w2.0"], &per_root_modules(""));
    Check::new(c.path()).save(false).unwrap();
    let mut modules = per_root_modules("");
    modules[1].1 = LINE_1.replace("#[ww_api_root]\n", "/// Line 1.\n#[ww_api_root]\n");
    write_per_root(&c, "0.1.1", ["w1.0", "w2.0"], &modules);
    Check::new(c.path()).save(false).unwrap();
    assert!(c.snapshot("test_api_0_1_1.wire_v1.Api@w1.0.ron").exists());
    let only_2 = |version: &str| {
        c.write_roots(
            version,
            &[("wire_v2::Api", "w2.0")],
            &[("common", COMMON), ("wire_v2", LINE_2)],
        );
    };
    only_2("0.1.1");
    let err = check(c.path(), false).1.unwrap_err();
    assert!(err.contains("test_api 0.1.0 -> 0.2.0 or later"), "{err}");
    let err = Check::new(c.path()).save(false).unwrap_err();
    assert!(err.contains("test_api 0.1.0 -> 0.2.0 or later"), "{err}");
    assert!(
        !c.snapshot("test_api_0_1_1.wire_v1.Api@w1.0.removed")
            .exists()
    );

    only_2("0.2.0");
    assert!(check(c.path(), false).1.is_ok());
    let saved = Check::new(c.path()).save(false).unwrap();
    assert!(
        saved.iter().any(|s| s.status == SaveStatus::Removed),
        "{saved:?}"
    );
    let saved = Check::new(c.path()).save(false).unwrap();
    assert!(
        saved.iter().all(|s| s.status == SaveStatus::UpToDate),
        "{saved:?}"
    );
    let (outcome, verdict) = check_current(c.path());
    assert!(verdict.is_ok(), "{outcome}\n{verdict:?}");
}

/// A root that only ever had a snapshot of the version being worked on was never shipped: removing it needs no bump.
#[test]
fn removal_of_a_root_never_shipped_needs_no_bump() {
    let c = TestCrate::new("removed_never_shipped");
    c.write_roots(
        "0.1.0",
        &[("wire_v2::Api", "w2.0")],
        &[("common", COMMON), ("wire_v2", LINE_2)],
    );
    Check::new(c.path()).save(false).unwrap();
    write_per_root(&c, "0.1.1", ["w1.0", "w2.0"], &per_root_modules(""));
    Check::new(c.path()).save(false).unwrap();
    c.write_roots(
        "0.1.1",
        &[("wire_v2::Api", "w2.0")],
        &[("common", COMMON), ("wire_v2", LINE_2)],
    );
    assert!(check(c.path(), false).1.is_ok());
    let saved = Check::new(c.path()).save(false).unwrap();
    assert!(
        saved.iter().any(|s| s.status == SaveStatus::Removed),
        "{saved:?}"
    );
    assert!(check_current(c.path()).1.is_ok());
}

/// A check keeps its loads in a cache that sees edits: it stays `Send` and `Sync`, checks given one cache share it,
/// also on other threads, and runs again after an edit see the edit (EVO-39, EVO-50).
#[test]
fn a_check_sees_the_source_as_it_is_now() {
    fn send_sync<T: Send + Sync>(_: &T) {}
    let c = TestCrate::new("check_sees_edits");
    write_per_root(&c, "0.1.0", ["w1.0", "w2.0"], &per_root_modules(""));
    let cache = CrateCache::default();
    Check::new(c.path())
        .cache(cache.clone())
        .save(false)
        .unwrap();
    let check = Check::new(c.path()).strict(true).cache(cache);
    send_sync(&check);
    assert!(check.run().unwrap().verdict().is_ok());
    let again = check.clone();
    let mut modules = per_root_modules("");
    modules[1].1 = LINE_1.replace("    fn read_once() -> Code;\n", "");
    write_per_root(&c, "0.1.0", ["w1.0", "w2.0"], &modules);
    let err = std::thread::spawn(move || again.run().unwrap().verdict().unwrap_err())
        .join()
        .unwrap();
    assert!(err.contains("API root `wire_v1::Api`"), "{err}");
    assert!(check.run().unwrap().verdict().is_err());
}

/// A shared type a w0 root reaches too (EVO-41): listed as changed on both roots, the w0 root's preliminary snapshot
/// shows it too, and the w0 root needs no bump of its own.
#[test]
fn shared_type_reached_by_a_design_line_root() {
    let c = TestCrate::new("shared_with_w0");
    let modules = per_root_modules("");
    write_per_root(&c, "0.1.0", ["w1.0", "w0.0"], &modules);
    Check::new(c.path()).save(false).unwrap();
    let wider: Vec<_> = modules
        .into_iter()
        .map(|(n, s)| {
            (
                n,
                s.replace(
                    "pub struct Code(pub u16);",
                    "pub struct Code(pub u16, pub u8);",
                ),
            )
        })
        .collect();
    write_per_root(&c, "0.2.0", ["w2.0", "w0.1"], &wider);
    let (outcome, verdict) = check(c.path(), true);
    assert!(verdict.is_ok(), "{outcome}\n{verdict:?}");
    let roots = roots_of(&outcome);
    assert_eq!(
        roots
            .shared
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
        ["shared `common::Code` changed on `wire_v1::Api` (w2.0), `wire_v2::Api` (w0.1)"]
    );
    assert_eq!(
        roots
            .minimal_version()
            .map(|v| wire_weaver_evolution::snapshot_files::triplet(&v)),
        Some("0.2.0".to_string())
    );
}

/// Line 2 of an API, and line 3 with `self_test` moved into a sub-level and `uptime` replaced there by a wider one.
const MOVE_W2: &str = r#"
#[ww_api_root(wire = "w2.1")]
#[effect(edit)]
pub trait Api {
    fn configure(rate: u16);
    property!(ro uptime: u32);
    fn self_test() -> bool;
}
"#;

const MOVE_W3: &str = r#"
#[ww_api_root(wire = "w3.0")]
#[effect(edit)]
pub trait Api {
    fn configure(rate: u16);
    ww_impl!(health: Health);
}

#[ww_trait]
#[effect(edit)]
pub trait Health {
    property!(ro uptime: u64);
    #[moved_from(w2.1, Api::self_test)]
    fn self_test() -> bool;
}
"#;

/// `#[moved_from]` (EVO-40) read from the source by [Check]: a crate's new line against its previous line's snapshot
/// reports the move and proposes nothing for it, `ww api save` refuses an attribute that doesn't hold.
#[test]
fn moved_from_is_read_from_the_source() {
    let c = TestCrate::new("moved_from_is_read_from_the_source");
    c.write("0.1.0", MOVE_W2).save();
    c.write("0.2.0", MOVE_W3);
    let (outcome, verdict) = check(c.path(), true);
    assert!(verdict.is_ok(), "{outcome}\n{verdict:?}");
    let text = outcome.to_string();
    has_all(
        &text,
        &[
            "breaking: Api::self_test moved to Health::self_test (#[moved_from], the same signature)",
            "rules_api.md#moving-a-resource-across-a-line-break",
            "breaking: Api::uptime removed",
            "proposal: Health::uptime is named like Api::uptime of w2.1, removed, but its signature differs",
        ],
    );
    assert!(!text.contains("Api::self_test removed"), "{text}");

    let same_line = MOVE_W3.replace("(w2.1, Api::self_test)", "(w3.0, Api::self_test)");
    c.write("0.2.0", &same_line);
    let err = check(c.path(), true).1.unwrap_err();
    has_all(
        &err,
        &[
            "#[moved_from(w3.0, Api::self_test)] on Health::self_test: the API is at w3.0: within a line",
        ],
    );
    let err = Check::new(c.path()).save(false).unwrap_err();
    assert!(
        err.contains("within a line a resource is its position"),
        "{err}"
    );
}

/// In a crate with several roots, a root that begins a new line has no snapshot of its own line: it is compared with
/// the previous line's root of the same name for its moves (EVO-40), and fails only on a `#[moved_from]` that doesn't
/// hold.
#[test]
fn moved_from_of_a_new_root() {
    let c = TestCrate::new("moved_from_of_a_new_root");
    c.write_roots(
        "0.1.0",
        &[("wire_v2::Api", "w2.1")],
        &[("wire_v2", MOVE_W2)],
    );
    Check::new(c.path()).save(false).unwrap();
    let roots = [("wire_v2::Api", "w2.1"), ("wire_v3::Api", "w3.0")];
    c.write_roots(
        "0.2.0",
        &roots,
        &[("wire_v2", MOVE_W2), ("wire_v3", MOVE_W3)],
    );
    let (outcome, verdict) = check(c.path(), false);
    assert!(verdict.is_ok(), "{outcome}\n{verdict:?}");
    let new_line = &roots_of(&outcome).roots[1];
    assert_eq!(new_line.root, "wire_v3::Api");
    has_all(
        &new_line.outcome.to_string(),
        &[
            "no snapshot to compare with",
            "the line before: ",
            "test_api_0_1_0.wire_v2.Api@w2.1.ron",
            "moved: Api::self_test moved to Health::self_test",
            "proposal: Health::uptime is named like Api::uptime of w2.1",
        ],
    );

    let nothing = MOVE_W3.replace("Api::self_test)", "Api::self_check)");
    c.write_roots(
        "0.2.0",
        &roots,
        &[("wire_v2", MOVE_W2), ("wire_v3", &nothing)],
    );
    let err = check(c.path(), false).1.unwrap_err();
    has_all(
        &err,
        &[
            "#[moved_from(w2.1, Api::self_check)] on Health::self_test: w2.1, compared with, has no Api::self_check",
            "test_api_0_1_0.wire_v2.Api@w2.1.ron",
        ],
    );
}

/// Line 1, 2 and 3 of a chain: `check` on line 1 becomes `self_test` on line 2, then moves into `Health` on line 3,
/// which keeps both links.
const CHAIN_W1: &str = r#"
#[ww_api_root(wire = "w1.0")]
#[effect(edit)]
pub trait Api {
    fn configure(rate: u16);
    fn check() -> bool;
}
"#;

const CHAIN_W2: &str = r#"
#[ww_api_root(wire = "w2.1")]
#[effect(edit)]
pub trait Api {
    fn configure(rate: u16);
    #[moved_from(w1.0, Api::check)]
    fn self_test() -> bool;
}
"#;

const CHAIN_W3: &str = r#"
#[ww_api_root(wire = "w3.0")]
#[effect(edit)]
pub trait Api {
    fn configure(rate: u16);
    ww_impl!(health: Health);
}

#[ww_trait]
#[effect(edit)]
pub trait Health {
    #[moved_from(w2.1, Api::self_test)]
    #[moved_from(w1.0, Api::check)]
    fn self_test() -> bool;
}
"#;

/// A chain over two breaks (EVO-40): the link to the line compared with is checked by the comparison, the older one
/// against the snapshot of its own line, on the first revision of the new line and on every later one; a link that
/// doesn't hold fails either way, one without a snapshot of its line is a warning.
#[test]
fn moved_from_chain_over_two_breaks() {
    let c = TestCrate::new("moved_from_chain_over_two_breaks");
    c.write("0.1.0", CHAIN_W1);
    save_one(c.path(), false);
    c.write("0.2.0", CHAIN_W2);
    assert_eq!(save_one(c.path(), false).status, SaveStatus::Saved);
    c.write("0.3.0", CHAIN_W3);
    let (outcome, verdict) = check(c.path(), true);
    assert!(verdict.is_ok(), "{outcome}\n{verdict:?}");
    assert!(
        outcome
            .to_string()
            .contains("Api::self_test moved to Health::self_test"),
        "{outcome}"
    );
    assert_eq!(save_one(c.path(), false).status, SaveStatus::Saved);

    // a later revision of line 3: both links are verified against their lines' snapshots
    c.write("0.3.1", &CHAIN_W3.replace("w3.0", "w3.1"));
    let (outcome, verdict) = check(c.path(), true);
    assert!(verdict.is_ok(), "{outcome}\n{verdict:?}");
    for (from, to, expected) in [
        (
            "(w1.0, Api::check)",
            "(w1.0, Api::nope)",
            "w1.0, compared with, has no Api::nope (as in ",
        ),
        (
            "(w2.1, Api::self_test)",
            "(w2.9, Api::self_test)",
            "w2.9 is newer than w2.1",
        ),
    ] {
        c.write("0.3.1", &CHAIN_W3.replace("w3.0", "w3.1").replace(from, to));
        let err = check(c.path(), true).1.unwrap_err();
        assert!(err.contains(expected), "{expected} not in {err}");
    }
    // a line without its snapshot can't be checked: said, not dropped
    std::fs::remove_file(c.snapshot("test_api_0_1_0.ron")).unwrap();
    // as if it had never been saved: the index follows the directory (EVO-98)
    ww_snapshots::index::write(&c.path().join(SNAPSHOTS_DIR)).unwrap();
    c.write("0.3.1", &CHAIN_W3.replace("w3.0", "w3.1"));
    let (outcome, verdict) = check(c.path(), true);
    assert!(verdict.is_ok(), "{outcome}\n{verdict:?}");
    assert!(
        outcome
            .to_string()
            .contains("#[moved_from(w1.0, Api::check)] on Health::self_test: not verified, ")
            && outcome.to_string().contains("has no snapshot of line 1"),
        "{outcome}"
    );
}

/// A `#[moved_from]` on a trait outside the root's tree is still checked: a whole-crate snapshot has every
/// `#[ww_trait]` of the crate, so nothing is skipped for not being reached from the root.
#[test]
fn moved_from_on_a_trait_outside_the_root_tree() {
    let c = TestCrate::new("moved_from_on_a_trait_outside_the_root_tree");
    c.write("0.1.0", MOVE_W2).save();
    let unused = format!(
        "{MOVE_W3}\n#[ww_trait] #[effect(edit)]\npub trait Unused {{\n    #[moved_from(w2.1, Api::configure)]\n    fn configure(rate: u16);\n}}\n"
    );
    c.write("0.2.0", &unused);
    let err = check(c.path(), true).1.unwrap_err();
    assert!(
        err.contains(
            "#[moved_from(w2.1, Api::configure)] on Unused::configure: Api::configure is still there on the new \
             version"
        ),
        "{err}"
    );
}

/// One crate in two layouts: everything in `lib.rs`, or the types and the sub-trait in `pub mod`s declared after the
/// root, re-exported at the same paths (a `ww_stdlib` crate split into topic modules).
const LAYOUT_TYPES: &str = r#"
#[derive_shrink_wrap]
pub struct Config {
    pub gain: u8,
    pub mode: Mode,
}

#[derive_shrink_wrap(ww_repr = u4)]
pub enum Mode {
    Off,
    On,
}

#[derive_shrink_wrap]
pub struct Unused {
    pub x: u8,
}
"#;

const LAYOUT_CHANNEL: &str = r#"
#[ww_trait]
#[effect(edit)]
pub trait Channel {
    fn mode() -> Mode;
    fn status() -> Status;
}

#[derive_shrink_wrap]
pub struct Status {
    pub on: bool,
}
"#;

const LAYOUT_API: &str = r#"
#[ww_api_root(wire = "w1.0")]
#[effect(edit)]
pub trait Api {
    fn config() -> Config;
    ww_impl!(channel: Channel);
}
"#;

fn write_in_lib_rs(c: &TestCrate) {
    c.write(
        "0.1.0",
        &format!("{LAYOUT_TYPES}{LAYOUT_CHANNEL}{LAYOUT_API}"),
    );
}

fn write_in_modules(c: &TestCrate) {
    c.write(
        "0.1.0",
        &format!(
            "pub mod channel;\npub use channel::{{Channel, Status}};\n{LAYOUT_API}\npub mod types;\n\
             pub use types::{{Config, Mode, Unused}};\n"
        ),
    )
    .write_module("types", LAYOUT_TYPES)
    .write_module("channel", &format!("use crate::types::Mode;\n{LAYOUT_CHANNEL}"));
}

/// The walker numbers types and traits in the order it reaches them in the source, so the two layouts are different
/// bundles of the same definitions: the check compares definitions, and a snapshot saved in one layout is up to date,
/// left as it was, in the other (EVO-75). The sub-trait in its own module keeps its root item (EVO-74).
#[test]
fn moving_definitions_into_modules_changes_nothing() {
    let c = TestCrate::new("layouts");
    write_in_lib_rs(&c);
    let in_lib_rs = wire_weaver_core::load_crate(c.path()).unwrap();
    write_in_modules(&c);
    let in_modules = wire_weaver_core::load_crate(c.path()).unwrap();
    assert!(
        in_modules
            .root
            .items
            .iter()
            .any(|item| item.ident == "Channel"),
        "{:?}",
        in_modules.root.items
    );
    let encode = |bundle: &ww_self::ApiBundleOwned| ww_self::snapshot::encode(bundle).unwrap();
    // the snapshots are in canonical order already (EVO-77)
    assert_eq!(encode(&in_lib_rs), encode(&in_modules));

    for (save_in, check_in) in [
        (
            write_in_lib_rs as fn(&TestCrate),
            write_in_modules as fn(&TestCrate),
        ),
        (write_in_modules, write_in_lib_rs),
    ] {
        let _ = std::fs::remove_dir_all(c.path().join(SNAPSHOTS_DIR));
        save_in(&c);
        c.save();
        let saved = std::fs::read_to_string(c.snapshot("test_api_0_1_0.ron")).unwrap();
        check_in(&c);
        assert_eq!(check_current(c.path()).1.unwrap(), "no changes");
        assert_eq!(save_one(c.path(), false).status, SaveStatus::UpToDate);
        assert_eq!(
            std::fs::read_to_string(c.snapshot("test_api_0_1_0.ron")).unwrap(),
            saved
        );
    }
    // a changed definition still is one
    write_in_modules(&c);
    c.write_module("types", &LAYOUT_TYPES.replace("pub x: u8", "pub x: u16"));
    let err = check_current(c.path()).1.unwrap_err();
    assert!(err.contains("The source differs from"), "{err}");
}

/// The crate of [moving_definitions_into_modules_changes_nothing] with every list it has written the other way
/// round: types, the sub-trait before its status type, a trait and a type no root reaches, `pub mod`s and
/// re-exports.
const ORDER_TYPES_REVERSED: &str = r#"
#[derive_shrink_wrap]
pub struct Unused {
    pub x: u8,
}

#[derive_shrink_wrap]
pub struct Spare {
    pub y: u8,
}

#[derive_shrink_wrap(ww_repr = u4)]
pub enum Mode {
    Off,
    On,
}

#[derive_shrink_wrap]
pub struct Config {
    pub gain: u8,
    pub mode: Mode,
}
"#;

const ORDER_CHANNEL_REVERSED: &str = r#"
#[derive_shrink_wrap]
pub struct Status {
    pub on: bool,
}

#[ww_trait]
#[effect(edit)]
pub trait Spare2 {
    fn spare() -> Spare;
}

#[ww_trait]
#[effect(edit)]
pub trait Channel {
    fn mode() -> Mode;
    fn status() -> Status;
}
"#;

/// A crate snapshot depends on the crate's API only (EVO-77): the same definitions in `lib.rs` or in `pub mod`s,
/// each in two orders, are byte-identical snapshots. The items inside a trait and the fields of a type keep their
/// order, which is the API's.
#[test]
fn snapshot_does_not_depend_on_layout_or_item_order() {
    let types = LAYOUT_TYPES.replace(
        "#[derive_shrink_wrap]\npub struct Unused",
        "#[derive_shrink_wrap]\npub struct Spare {\n    pub y: u8,\n}\n\n#[derive_shrink_wrap]\npub struct Unused",
    );
    let channel = format!(
        "{LAYOUT_CHANNEL}\n#[ww_trait] #[effect(edit)]\npub trait Spare2 {{\n    fn spare() -> Spare;\n}}\n"
    );
    let modules_lib_rs = format!(
        "pub mod types;\npub use types::{{Config, Mode, Spare, Unused}};\npub mod channel;\n\
         pub use channel::{{Channel, Spare2, Status}};\n{LAYOUT_API}"
    );
    let modules_reversed_lib_rs = format!(
        "{LAYOUT_API}pub use channel::{{Status, Spare2, Channel}};\npub mod channel;\n\
         pub use types::{{Unused, Spare, Mode, Config}};\npub mod types;\n"
    );
    let layouts = [
        ("lib.rs", format!("{types}{channel}{LAYOUT_API}"), vec![]),
        (
            "lib.rs reversed",
            format!("{LAYOUT_API}{ORDER_CHANNEL_REVERSED}{ORDER_TYPES_REVERSED}"),
            vec![],
        ),
        (
            "modules",
            modules_lib_rs,
            vec![
                ("types", types.clone()),
                ("channel", format!("use crate::types::*;\n{channel}")),
            ],
        ),
        (
            "modules reversed",
            modules_reversed_lib_rs,
            vec![
                ("types", ORDER_TYPES_REVERSED.to_owned()),
                (
                    "channel",
                    format!("use crate::types::*;\n{ORDER_CHANNEL_REVERSED}"),
                ),
            ],
        ),
    ];
    let c = TestCrate::new("orders");
    let mut encoded = vec![];
    for (name, lib_rs, modules) in &layouts {
        let _ = std::fs::remove_dir_all(c.path().join("src"));
        std::fs::create_dir_all(c.path().join("src")).unwrap();
        c.write("0.1.0", lib_rs);
        for (module, source) in modules {
            c.write_module(module, source);
        }
        let bundle = wire_weaver_core::load_crate(c.path()).unwrap();
        let traits: Vec<_> = bundle.root.items.iter().map(|i| i.ident.as_str()).collect();
        assert_eq!(traits, ["Api", "Channel", "Spare2"], "{name}");
        encoded.push((name, ww_self::snapshot::encode(&bundle).unwrap()));
    }
    let (first, bytes) = &encoded[0];
    for (name, other) in &encoded[1..] {
        assert_eq!(bytes, other, "{first} and {name} give different snapshots");
    }
}

/// A snapshot saved in another order (by a `ww` before EVO-77, in source order) is the same definitions: the check
/// says `no changes`, and `ww api save` writes it once in canonical order, then leaves it.
#[test]
fn snapshot_in_another_order_is_saved_again_once() {
    let c = TestCrate::new("old_order");
    write_in_lib_rs(&c);
    let canonical = wire_weaver_core::load_crate(c.path()).unwrap();
    let mut old_order = canonical.clone();
    old_order.root.items.reverse();
    for (id, item) in old_order.root.items.iter_mut().enumerate() {
        item.id = shrink_wrap::UNib32(id as u32);
    }
    let path = c.snapshot("test_api_0_1_0.ron");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, ww_snapshots::file::render_ron(&old_order).unwrap()).unwrap();

    assert_eq!(check_current(c.path()).1.unwrap(), "no changes");
    assert_eq!(save_one(c.path(), false).status, SaveStatus::Reformatted);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        ww_snapshots::file::render_ron(&canonical).unwrap()
    );
    assert_eq!(save_one(c.path(), false).status, SaveStatus::UpToDate);
}

/// This crate's own frozen fixture (EVO-70, no `ww_stdlib` crate): `pins_fixture_api` embeds a dependency's trait
/// the way the former `nucleo_g0b1re_api` one did (now `vhrdtech/ww_stdlib`'s own `nucleo_g0b1re_fixture`), so
/// `pins::refresh` keeps a test here now that `ww_stdlib` left this repository (P2401#16nov-0955h).
fn pins_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pins_fixture_api")
}

/// `pins_dep` is a real workspace member (`tests/pins_dep`), not a throwaway path dependency: the resolver that
/// decodes a `SkippedFullVersion` signature finds a crate's definitions by name and version among the walked
/// workspace's own crates, so the embedded dependency a frozen fixture pins needs to be one of those, the same way
/// the former `ww_stdlib` crates were.
fn pins_dep_source() -> PathBuf {
    repo().join("tests/pins_dep")
}

fn pins_fixture_snapshot(crate_dir: &Path) -> PathBuf {
    crate_dir
        .join(SNAPSHOTS_DIR)
        .join("pins_fixture_api_0_1_0.ron")
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .to_path_buf()
}

/// The fixture copied into `c`: its path dependencies made absolute, `pins_dep` pointed at `dep_dir` (the real
/// `tests/pins_dep` without one), with its saved snapshot alongside.
fn copy_pins_fixture(c: &TestCrate, dep_dir: Option<&Path>) {
    let fixture = pins_fixture();
    let mut cargo_toml = std::fs::read_to_string(fixture.join("Cargo.toml"))
        .unwrap()
        .replace(
            "path = \"../../../../../../",
            &format!("path = \"{}/", repo().display()),
        )
        .replace(
            "path = \"../../../../",
            &format!("path = \"{}/crates/model/", repo().display()),
        );
    if let Some(dep_dir) = dep_dir {
        let real = format!("path = \"{}/tests/pins_dep\"", repo().display());
        assert!(cargo_toml.contains(&real), "{cargo_toml}");
        cargo_toml = cargo_toml.replace(&real, &format!("path = \"{}\"", dep_dir.display()));
    }
    std::fs::write(c.path().join("Cargo.toml"), cargo_toml).unwrap();
    let lib_rs = std::fs::read_to_string(fixture.join("src/lib.rs")).unwrap();
    std::fs::write(c.path().join("src/lib.rs"), lib_rs).unwrap();
    let snapshots = c.path().join(SNAPSHOTS_DIR);
    std::fs::create_dir_all(&snapshots).unwrap();
    for entry in std::fs::read_dir(fixture.join(SNAPSHOTS_DIR)).unwrap() {
        let path = entry.unwrap().path();
        std::fs::copy(&path, snapshots.join(path.file_name().unwrap())).unwrap();
    }
}

/// A copy of `pins_dep` (the fixture's embedded dependency) under `c`, its `src/lib.rs` changed by `edit`: a
/// dependency change in place, as a session makes one to a crate it doesn't own.
fn changed_pins_dep(c: &TestCrate, edit: impl Fn(String) -> String) -> PathBuf {
    let dep = c.path().join("pins_dep");
    std::fs::create_dir_all(dep.join("src")).unwrap();
    let source = pins_dep_source();
    let lib_rs = std::fs::read_to_string(source.join("src/lib.rs")).unwrap();
    let changed = edit(lib_rs.clone());
    assert_ne!(changed, lib_rs, "the edit changed nothing");
    std::fs::write(dep.join("src/lib.rs"), changed).unwrap();
    std::fs::write(
        dep.join("Cargo.toml"),
        format!(
            "[package]\nname = \"pins_dep\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n\
             [package.metadata.wire_weaver]\nwire = \"w1.0\"\n\n[dependencies]\n\
             ww_api = {{ path = \"{}/crates/model/ww_api\", default-features = false }}\n",
            repo().display()
        ),
    )
    .unwrap();
    dep
}

const PINS_DEP_ID: &str = "    pub id: MaxLen<RefVec<'i, u8>, 16>,";

/// [Check] of `c` against the frozen fixture's saved snapshot, through `cache`.
fn check_pins_fixture(c: &TestCrate, cache: &CrateCache) -> Outcome {
    Check::new(c.path())
        .against(pins_fixture_snapshot(c.path()))
        .cache(cache.clone())
        .run()
        .unwrap()
}

/// `pins::refresh` on this crate's own fixture, no `ww_stdlib` involved (EVO-70): a pin that still matches its
/// dependency's current signature is left alone.
#[test]
fn pins_refresh_leaves_a_current_pin_alone() {
    let c = TestCrate::new("pins-unchanged");
    copy_pins_fixture(&c, None);
    let cache = CrateCache::default();
    let outcome = check_pins_fixture(&c, &cache);
    assert_eq!(outcome.verdict().unwrap(), "no changes", "{outcome}");

    let snapshot = pins_fixture_snapshot(c.path());
    let before = std::fs::read_to_string(&snapshot).unwrap();
    let refreshed = pins::refresh(c.path(), Some(&snapshot), false, false, &cache).unwrap();
    assert!(refreshed.refreshed.is_empty(), "{:?}", refreshed.refreshed);
    assert_eq!(std::fs::read_to_string(&snapshot).unwrap(), before);
}

/// A compatible change of `pins_dep` (the embedded dependency, its id's max length raised) passes the fixture's
/// check, and `pins::refresh` updates only the pin's bytes (EVO-70): before, any change of an embedded definition
/// read as "definitions changed" against the fixture, and sessions edited the pinned signatures by hand.
#[test]
fn pins_refresh_updates_a_compatible_dependency_change() {
    let c = TestCrate::new("pins-compatible");
    let dep = changed_pins_dep(&c, |lib_rs| {
        lib_rs.replace(PINS_DEP_ID, "    pub id: MaxLen<RefVec<'i, u8>, 32>,")
    });
    copy_pins_fixture(&c, Some(&dep));
    let cache = CrateCache::default();
    let snapshot = pins_fixture_snapshot(c.path());
    let outcome = check_pins_fixture(&c, &cache);
    let Outcome::Compared(comparison) = &outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(comparison.report.change, Change::Compatible, "{outcome}");
    assert!(pins::wire_compatible(&comparison.report));

    let saved = std::fs::read_to_string(&snapshot).unwrap();
    let refreshed = pins::refresh(c.path(), Some(&snapshot), false, false, &cache).unwrap();
    let what: Vec<_> = refreshed
        .refreshed
        .iter()
        .map(|r| r.what.as_str())
        .collect();
    assert_eq!(
        what,
        ["trait pins_dep::ValueApi"],
        "{:?}",
        refreshed.refreshed
    );
    let text = std::fs::read_to_string(&snapshot).unwrap();
    assert_ne!(text, saved);
    // only the pin's bytes changed
    assert_eq!(text.lines().count(), saved.lines().count());

    let outcome = check_pins_fixture(&c, &cache);
    assert_eq!(outcome.verdict().unwrap(), "no changes", "{outcome}");
}

/// A breaking change of `pins_dep` (the id's type) fails the fixture's check, and `pins::refresh` refuses it
/// unless the break is accepted on purpose (EVO-70).
#[test]
fn pins_refresh_requires_accept_breaking_for_a_breaking_dependency_change() {
    let c = TestCrate::new("pins-breaking");
    let dep = changed_pins_dep(&c, |lib_rs| lib_rs.replace(PINS_DEP_ID, "    pub id: u32,"));
    copy_pins_fixture(&c, Some(&dep));
    let cache = CrateCache::default();
    let snapshot = pins_fixture_snapshot(c.path());
    let outcome = check_pins_fixture(&c, &cache);
    let Outcome::Compared(comparison) = &outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(comparison.report.change, Change::Breaking, "{outcome}");
    assert!(!pins::wire_compatible(&comparison.report));

    let saved = std::fs::read_to_string(&snapshot).unwrap();
    let err = pins::refresh(c.path(), Some(&snapshot), false, false, &cache).unwrap_err();
    has_all(&err, &["field `id`", "--accept-breaking"]);
    assert_eq!(std::fs::read_to_string(&snapshot).unwrap(), saved);

    // accepted on purpose: refreshed, and the fixture then compares clean
    pins::refresh(c.path(), Some(&snapshot), true, false, &cache).unwrap();
    let outcome = check_pins_fixture(&c, &cache);
    assert_eq!(outcome.verdict().unwrap(), "no changes", "{outcome}");
}

/// `pins::refresh` of a crate without a saved snapshot errors, whether the path given doesn't exist or the
/// crate's current version was simply never saved (EVO-70).
#[test]
fn pins_refresh_errors_without_a_snapshot() {
    let c = TestCrate::new("pins-no-snapshot");
    copy_pins_fixture(&c, None);
    let cache = CrateCache::default();

    let missing = c.path().join(SNAPSHOTS_DIR).join("not_saved.ron");
    let err = pins::refresh(c.path(), Some(&missing), false, false, &cache).unwrap_err();
    has_all(&err, &["no such snapshot to refresh"]);

    std::fs::remove_dir_all(c.path().join(SNAPSHOTS_DIR)).unwrap();
    let err = pins::refresh(c.path(), None, false, false, &cache).unwrap_err();
    has_all(&err, &["no such snapshot to refresh"]);
}

/// `enum Kind` with `ww_repr = repr`, a unit variant `K<n>` for each of `numbers`, then the lines of `rest`.
fn kind_enum(repr: &str, numbers: impl IntoIterator<Item = u32>, rest: &str) -> String {
    let variants: String = numbers
        .into_iter()
        .map(|n| format!("    K{n} = {n},\n"))
        .collect();
    format!("#[derive_shrink_wrap(ww_repr = {repr})]\npub enum Kind {{\n{variants}{rest}}}\n")
}

/// Those of `messages` about an enum's numbers: an added variant is also told to have no `#[since]`.
fn about_numbers(messages: &[String]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m.starts_with("enum `"))
        .cloned()
        .collect()
}

/// What the check of `new` at 0.2.0 against the snapshot of `old` at 0.1.0 says about an enum's numbers: warnings
/// and notes.
fn last_number_said(name: &str, old: &str, new: &str) -> (Vec<String>, Vec<String>) {
    let c = TestCrate::new(name);
    c.write("0.1.0", old).save();
    c.write("0.2.0", new);
    let (outcome, _) = check(c.path(), false);
    let Outcome::Compared(compared) = outcome else {
        panic!("nothing compared: {outcome}");
    };
    let report = &compared.report;
    (
        about_numbers(&report.warnings),
        about_numbers(&report.notes),
    )
}

const NOTHING: (Vec<String>, Vec<String>) = (vec![], vec![]);

/// EVO-115: a variant that takes the last number of a fixed-width enum is warned about, for each width.
#[test]
fn last_number_taken_is_warned() {
    for (repr, last) in [("u1", 1), ("nib", 15), ("u4", 15), ("u8", 255)] {
        let old = kind_enum(repr, 0..last, "");
        let new = kind_enum(repr, 0..=last, "");
        let (warnings, notes) = last_number_said(&format!("last-number-{repr}"), &old, &new);
        assert_eq!(warnings.len(), 1, "{repr}: {warnings:?}");
        for expected in [
            "enum `Kind`".to_string(),
            format!("gives {last}, the last number of its `ww_repr = {repr}`"),
            format!("to `K{last}`"),
            "can never get another variant".to_string(),
            "`Extended` variant".to_string(),
            "widen `Kind`".to_string(),
            "#[full_enum(\"reason\")]".to_string(),
        ] {
            assert!(
                warnings[0].contains(&expected),
                "'{expected}' not in: {}",
                warnings[0]
            );
        }
        assert!(notes.is_empty(), "{repr}: {notes:?}");
    }
}

/// The last number taken while lower ones are free: the warning says how many.
#[test]
fn last_number_taken_above_free_ones_counts_them() {
    let old = kind_enum("u4", 0..2, "");
    let new = kind_enum("u4", [0, 1, 15], "");
    let (warnings, _) = last_number_said("last-number-gap", &old, &new);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("the 13 numbers still free below"),
        "{warnings:?}"
    );
}

/// The snapshot has the last number already, so it is too late to say anything, also when another variant is added.
#[test]
fn last_number_in_the_snapshot_is_not_reported() {
    let full = kind_enum("u4", 0..16, "");
    assert_eq!(last_number_said("last-number-old", &full, &full), NOTHING);
    let old = kind_enum("u4", (0..14).chain([15]), "");
    assert_eq!(last_number_said("last-number-fill", &old, &full), NOTHING);
    // the same enum under another name
    let renamed = format!("#[moved_from(crate::Kind)]\n{full}").replace("enum Kind", "enum Mode");
    assert_eq!(
        last_number_said("last-number-renamed", &full, &renamed),
        NOTHING
    );
}

/// The last number may go to a variant that carries an enum that grows itself, whatever its name.
#[test]
fn a_last_variant_that_grows_is_not_reported() {
    let old = kind_enum("u4", 0..15, "");
    let more = "#[derive_shrink_wrap(ww_repr = unib32)]\npub enum More { A }\n";
    let narrow = "#[derive_shrink_wrap(ww_repr = u4)]\npub enum More { A, B }\n";
    let lazy = kind_enum("u4", 0..15, "    Extended { op: RefBox<'i, More> } = 15,\n")
        .replace("enum Kind", "enum Kind<'i>");
    let cases = [
        kind_enum("u4", 0..15, "    Extended(More) = 15,\n") + more,
        kind_enum("u4", 0..15, "    Extended(More) = 15,\n") + narrow,
        kind_enum("u4", 0..15, "    Rest { more: More } = 15,\n") + more,
        lazy + more,
    ];
    for (i, new) in cases.iter().enumerate() {
        let said = last_number_said(&format!("last-number-extended-{i}"), &old, new);
        assert_eq!(said, NOTHING, "{new}");
    }
}

/// A variant that is only named `Extended`, or carries what can't grow either, is warned about.
#[test]
fn an_extended_variant_that_cannot_grow_is_warned() {
    let old = kind_enum("u4", 0..15, "");
    let unit = kind_enum("u4", 0..15, "    Extended = 15,\n");
    let number = kind_enum("u4", 0..15, "    Extended(u8) = 15,\n");
    let carrying = kind_enum("u4", 0..15, "    Extended(More) = 15,\n");
    let closed =
        "#[derive_shrink_wrap(ww_repr = unib32, no_future_version)]\npub enum More { A }\n";
    let full = "#[derive_shrink_wrap(ww_repr = u1)]\npub enum More { A, B }\n";
    let cases = [
        (unit, false),
        (number, false),
        (carrying.clone() + closed, true),
        (carrying + full, true),
    ];
    for (i, (new, names_the_carried)) in cases.iter().enumerate() {
        let (warnings, _) = last_number_said(&format!("last-number-stuck-{i}"), &old, new);
        assert_eq!(warnings.len(), 1, "{new}: {warnings:?}");
        assert_eq!(
            warnings[0].contains("`More`, which `Extended` carries, can't grow itself"),
            *names_the_carried,
            "{warnings:?}"
        );
    }
}

/// A catch-all takes no number, and a unib32 enum has no last one.
#[test]
fn catch_all_and_unib32_are_not_reported() {
    let catch_all = "    #[future_version]\n    Unknown(u32),\n";
    let old = kind_enum("u4, final_structure", 0..11, catch_all);
    let new = kind_enum("u4, final_structure", 0..12, catch_all);
    assert_eq!(
        last_number_said("last-number-catch-all", &old, &new),
        NOTHING
    );
    let old = kind_enum("unib32", 0..15, "");
    let new = kind_enum("unib32", 0..16, "");
    assert_eq!(last_number_said("last-number-unib32", &old, &new), NOTHING);
}

/// `#[full_enum("reason")]` silences the warning and leaves the verdict as it is.
#[test]
fn an_enum_full_on_purpose_is_not_reported() {
    let old = kind_enum("u4", 0..15, "");
    let new = kind_enum("u4", 0..16, "");
    let marked = format!("#[full_enum(\"one per hexadecimal digit\")]\n{new}");
    let c = TestCrate::new("last-number-full-enum");
    c.write("0.1.0", &old).save();
    c.write("0.2.0", &new);
    let (warned, verdict) = check(c.path(), false);
    assert!(warned.to_string().contains("#[full_enum(\"reason\")]"));
    c.write("0.2.0", &marked);
    let (silent, same_verdict) = check(c.path(), false);
    assert!(!silent.to_string().contains("full_enum"), "{silent}");
    assert_eq!(verdict, same_verdict, "the warning is not in the verdict");
}

/// `#[full_enum]` without a reason is an error of the check, as it is one of the compiler.
#[test]
fn a_full_enum_without_a_reason_is_an_error() {
    let new = kind_enum("u1", 0..2, "");
    let c = TestCrate::new("last-number-no-reason");
    for attr in ["#[full_enum]", "#[full_enum()]", "#[full_enum(\"\")]"] {
        c.write("0.1.0", &format!("{attr}\n{new}"));
        let e = Check::new(c.path()).run().unwrap_err();
        assert!(e.contains("Kind"), "{attr}: {e}");
        assert!(e.contains("expected #[full_enum("), "{attr}: {e}");
    }
}

/// An enum that is new as a whole is warned about only when all its numbers are taken and it has three bits or
/// more, with or without a snapshot of the crate.
#[test]
fn a_new_enum_is_warned_from_three_bits_on() {
    let old = "#[derive_shrink_wrap]\npub struct Status { pub on: bool }\n";
    for (repr, numbers, warned) in [
        ("u1", vec![0, 1], false),
        ("u2", vec![0, 1, 2, 3], false),
        ("u3", (0..8).collect(), true),
        ("u3", vec![0, 7], false),
        ("nib", (0..16).collect(), true),
        ("nib", (0..15).collect(), false),
    ] {
        let name = format!("last-number-new-{repr}-{}", numbers.len());
        let new = kind_enum(repr, numbers, "");
        let (warnings, notes) = last_number_said(&name, old, &format!("{old}{new}"));
        assert_eq!(warnings.len(), usize::from(warned), "{name}: {warnings:?}");
        assert!(notes.is_empty(), "{name}: {notes:?}");

        let c = TestCrate::new(&format!("{name}-first"));
        c.write("0.1.0", &new);
        let (outcome, verdict) = check(c.path(), false);
        assert!(matches!(outcome, Outcome::NoSnapshot(_)), "{outcome}");
        assert!(verdict.is_ok(), "{verdict:?}");
        let warnings = about_numbers(outcome.warnings());
        assert_eq!(warnings.len(), usize::from(warned), "{name}: {warnings:?}");
    }
}

/// Few numbers left are noted when the change took one: at most an eighth of them.
#[test]
fn few_numbers_left_are_noted() {
    let with = |count| kind_enum("u4", 0..count, "");
    assert_eq!(
        last_number_said("few-left-three", &with(12), &with(13)),
        NOTHING
    );
    let (warnings, notes) = last_number_said("few-left-two", &with(13), &with(14));
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("2 of the 16 numbers") && notes[0].contains("after `K13`"),
        "{notes:?}"
    );
    // nothing taken by this change
    assert_eq!(
        last_number_said("few-left-same", &with(14), &with(14)),
        NOTHING
    );
    // three of four taken: no hint for u2
    let old = kind_enum("u2", 0..2, "");
    let new = kind_enum("u2", 0..3, "");
    assert_eq!(last_number_said("few-left-u2", &old, &new), NOTHING);
}

/// With `require_current` the snapshot of the version worked on has the number already: the previous version's
/// decides.
#[test]
fn last_number_is_warned_with_the_current_snapshot_saved() {
    let c = TestCrate::new("last-number-current");
    c.write("0.1.0", &kind_enum("u4", 0..15, "")).save();
    c.write("0.2.0", &kind_enum("u4", 0..16, "")).save();
    let outcome = Check::new(c.path()).require_current(true).run().unwrap();
    let Outcome::Compared(compared) = &outcome else {
        panic!("nothing compared: {outcome}");
    };
    let warnings = about_numbers(&compared.report.warnings);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
}

/// A crate with several API roots says it on the root that reaches the enum.
#[test]
fn last_number_is_warned_on_its_root() {
    let api = "#[ww_api_root]\n#[effect(edit)]\npub trait Api {\n    fn set(kind: Kind);\n}\n";
    let other = "#[ww_api_root]\n#[effect(edit)]\npub trait Api {\n    fn stop();\n}\n";
    let old = format!("{api}{}", kind_enum("u4", 0..15, ""));
    let new = format!("{api}{}", kind_enum("u4", 0..16, ""));
    let c = TestCrate::new("last-number-roots");
    let roots = [("wire_v1::Api", "w1.0"), ("wire_v2::Api", "w2.0")];
    c.write_roots("0.1.0", &roots, &[("wire_v1", other), ("wire_v2", &old)]);
    Check::new(c.path()).save(false).unwrap();
    c.write_roots("0.2.0", &roots, &[("wire_v1", other), ("wire_v2", &new)]);
    let (outcome, _) = check(c.path(), false);
    let Outcome::Roots(roots) = &outcome else {
        panic!("not a crate with roots: {outcome}");
    };
    let counts: Vec<usize> = roots
        .roots
        .iter()
        .map(|root| match &root.outcome {
            Outcome::Compared(c) => about_numbers(&c.report.warnings).len(),
            other => panic!("nothing compared: {other}"),
        })
        .collect();
    assert_eq!(counts, [0, 1], "{outcome}");
}
