//! A root's common-error detail type (`#[ww_api_root(detail = D)]`, API-80): declaring one is compatible, a changed
//! one is read both ways like any type, removing it breaks handlers and clients but keeps the wire.

use super::*;

/// An API line with `root_args` and the detail types it may name.
fn api(root_args: &str, holder: &str) -> String {
    format!(
        r#"
    #[ww_api_root({root_args})]
    #[effect(read)]
    pub trait Api {{
        fn read() -> u32;
    }}

    #[derive_shrink_wrap(borrowed, owned, display, derive(Debug, Clone), ww_repr = unib32)]
    pub enum Holder {{
        {holder}
    }}

    #[derive_shrink_wrap(borrowed, owned, derive(Debug, Clone))]
    pub struct Owner {{
        pub name: String,
    }}
"#
    )
}

const LEDS: &str = "/// the LEDs\n        Leds,";
const LEDS_CONSOLE: &str = "/// the LEDs\n        Leds,\n        /// the console\n        Console,";

#[test]
fn declaring_a_detail_type_is_compatible() {
    let old = load("0.1.0", &api(r#"wire = "w1.0""#, LEDS));
    let new = load("0.1.0", &api(r#"wire = "w1.0", detail = Holder"#, LEDS));
    let report = compare(&old, &new).unwrap();
    assert_eq!(report.change, Change::Compatible, "{report:#?}");
    assert_eq!(
        report.compatible,
        ["common-error detail type Holder declared"]
    );
    assert_eq!(report.wire_bump, WireBump::None, "{report:#?}");
}

#[test]
fn a_changed_detail_type_is_read_both_ways() {
    let old = load("0.1.0", &api(r#"wire = "w1.0", detail = Holder"#, LEDS));
    // a new variant at the end of an evolvable enum: older clients show it as bytes
    let added = load(
        "0.1.0",
        &api(r#"wire = "w1.0", detail = Holder"#, LEDS_CONSOLE),
    );
    let report = compare(&old, &added).unwrap();
    assert_eq!(report.change, Change::Compatible, "{report:#?}");
    // another type the old version's details don't decode as
    let other = load("0.1.0", &api(r#"wire = "w1.0", detail = Owner"#, LEDS));
    let report = compare(&old, &other).unwrap();
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
    assert_eq!(report.breaking.len(), 1, "{report:#?}");
    assert_eq!(report.breaking[0].rule, Rule::Type);
    assert!(
        report.breaking[0].contains("common-error detail type: "),
        "{}",
        report.breaking[0]
    );
}

#[test]
fn removing_the_detail_type_breaks_the_crate_not_the_wire() {
    let old = load("0.1.0", &api(r#"wire = "w1.0", detail = Holder"#, LEDS));
    let new = load("0.1.0", &api(r#"wire = "w1.0""#, LEDS));
    let report = compare(&old, &new).unwrap();
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
    assert_eq!(report.breaking.len(), 1, "{report:#?}");
    assert_eq!(report.breaking[0].rule, Rule::Detail);
    assert!(
        report.breaking[0].contains("common-error detail type Holder removed"),
        "{}",
        report.breaking[0]
    );
    assert_eq!(report.wire_bump, WireBump::None, "the wire keeps");
}
