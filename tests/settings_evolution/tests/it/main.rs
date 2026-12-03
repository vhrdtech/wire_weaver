//! `ww api check` on later versions of `settings_evolution_api`'s settings group, each against the released version's
//! snapshot: the compatible changes pass, each break of a rule of stored settings fails with that rule.

use std::path::Path;
use wire_weaver_cli::cmd::api::check::{self, CheckOptions, Checked};

const AGAINST: &str = "tests/settings_evolution_api/api_snapshots/settings_evolution_api_0_1_0.ron";

/// `ww api check` on the fixture `name`, run from the repository root, with what it printed as a transcript.
fn check(name: &str) -> (Checked, String) {
    console::set_colors_enabled(false);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_current_dir(&root).expect("the repository root");
    let crate_path = format!("tests/settings_evolution/fixtures/{name}");
    let checked = check::render(
        crate_path.clone().into(),
        CheckOptions {
            against: Some(AGAINST.into()),
            ..CheckOptions::default()
        },
    )
    .expect("checks");
    let mut transcript = format!(
        "$ ww api check {crate_path} --against {AGAINST}\n{}",
        checked.text
    );
    if let Err(e) = &checked.verdict {
        transcript.push_str(&format!("error: {e}\n"));
    }
    (checked, transcript)
}

/// The verdict's error, which names the rule broken.
fn failure(name: &str) -> String {
    let (checked, transcript) = check(name);
    match checked.verdict {
        Ok(()) => panic!("{name} passed:\n{transcript}"),
        Err(e) => {
            assert!(transcript.contains("settings: "), "{transcript}");
            e
        }
    }
}

#[test]
fn book_output_compatible() {
    let (checked, transcript) = check("compatible");
    assert_eq!(checked.verdict, Ok(()), "{transcript}");
    book_outputs::check("settings/check_compatible.txt", &transcript);
}

#[test]
fn book_output_slot_removed() {
    let (checked, transcript) = check("slot_removed");
    let error = checked
        .verdict
        .expect_err("a removed slot not retired fails");
    assert!(
        error.contains("slot 3 (led_on_at_boot) removed without retiring its slot"),
        "{error}"
    );
    book_outputs::check("settings/check_slot_removed.txt", &transcript);
}

#[test]
fn retired_slot_used_again() {
    let error = failure("retired_reused");
    assert!(
        error.contains("slot 4 (haptics) added on a retired slot"),
        "{error}"
    );
}

#[test]
fn retired_slot_un_retired() {
    let error = failure("un_retired");
    assert!(error.contains("slot 4 un-retired"), "{error}");
}

#[test]
fn slot_type_changed() {
    let error = failure("type_changed");
    assert!(error.contains("slot 1 (name)"), "{error}");
    assert!(error.contains("a max length change"), "{error}");
}
