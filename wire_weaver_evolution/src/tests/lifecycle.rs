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
