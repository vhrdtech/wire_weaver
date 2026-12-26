//! `#[lifecycle]` and `#[safe]` (API-85): no message changes with them, a change is reported.

use super::*;

fn api(lifecycle: &str, safe: &str) -> String {
    format!(
        r#"
    #[ww_api_root(wire = "w1.0")]
    pub trait Api {{
        {lifecycle} ww_impl!(motor: Motor);
    }}
    #[ww_trait]
    #[effect(actuate)]
    pub trait Motor {{
        {safe} property!(rw enabled: bool);
    }}
"#
    )
}

#[test]
fn a_changed_declaration_is_reported() {
    let without = load("0.1.0", &api("", ""));
    let with = load(
        "0.1.0",
        &api(
            "#[lifecycle(hold = optional, time = \"1 s\")]",
            "#[safe(false)]",
        ),
    );
    let report = compare(&without, &with).unwrap();
    assert!(report.breaking.is_empty(), "{report:#?}");
    let compatible = report.compatible.join("\n");
    for expected in [
        "#[lifecycle(hold = optional, time = \"1000 ms\")] added",
        "#[safe(lost = false, start = false)] added",
    ] {
        assert!(compatible.contains(expected), "{compatible}");
    }
    let report = compare(&with, &with).unwrap();
    assert_eq!(report.change, Change::None, "{report:#?}");
}

const OPTIONAL: &str = "#[lifecycle(hold = optional, time = \"1 s\")]";
const REQUIRED: &str = "#[lifecycle(hold = required, time = \"1 s\")]";

fn report(old: (&str, &str), new: (&str, &str)) -> Report {
    let old = load("0.1.0", &api(old.0, old.1));
    let new = load("0.1.0", &api(new.0, new.1));
    compare(&old, &new).unwrap()
}

fn breaks(report: &Report, expected: &str) {
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
    assert!(
        report.breaking.iter().any(|f| f.contains(expected)),
        "{expected}: {report:#?}"
    );
}

#[test]
fn a_hold_that_became_required_is_breaking() {
    breaks(
        &report((OPTIONAL, ""), (REQUIRED, "")),
        "hold became required",
    );
    breaks(&report(("", ""), (REQUIRED, "")), "hold became required");
    let relaxed = report((REQUIRED, ""), (OPTIONAL, ""));
    assert!(relaxed.breaking.is_empty(), "{relaxed:#?}");
}

#[test]
fn a_removed_declaration_is_breaking() {
    breaks(&report((OPTIONAL, ""), ("", "")), "removed");
    breaks(
        &report(("", "#[safe(false)]"), ("", "")),
        "value removed for lost",
    );
    breaks(
        &report(
            ("", "#[safe(lost = false, start = false)]"),
            ("", "#[safe(lost = false)]"),
        ),
        "value removed for start",
    );
    let changed = report(("", "#[safe(false)]"), ("", "#[safe(true)]"));
    assert!(changed.breaking.is_empty(), "{changed:#?}");
}

#[test]
fn a_silencing_none_is_no_protection_to_lose() {
    let none = "#[lifecycle(none = \"indication only\")]";
    let report = report((none, ""), ("", ""));
    assert!(report.breaking.is_empty(), "{report:#?}");
}
