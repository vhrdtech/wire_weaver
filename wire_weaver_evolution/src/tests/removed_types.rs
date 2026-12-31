//! EVO-120: a removed type breaks the wire unless only a removed variant brought it there.

use super::*;

/// `Hold` carries `Op`, which carries `Time`; `rest` has what else the crate declares.
fn with_hold(rest: &str) -> String {
    format!(
        "#[derive_shrink_wrap(ww_repr = u4)]
        pub enum Kind {{ Read, Hold {{ op: Op }}, Write {{ at: u8 }} = 3 }}
        #[derive_shrink_wrap]
        pub struct Op {{ pub time: Time, pub more: Vec<Time> }}
        #[derive_shrink_wrap]
        pub struct Time {{ pub ms: u16 }}
        {rest}"
    )
}

/// The same crate without `Hold`, `Op` and `Time`.
fn without_hold(rest: &str) -> String {
    format!(
        "#[derive_shrink_wrap(ww_repr = u4)]
        pub enum Kind {{ Read, Write {{ at: u8 }} = 3 }}
        {rest}"
    )
}

fn assert_wire(old: &str, new: &str, bump: WireBump) -> Report {
    let report = report(old, new);
    assert_eq!(report.change, Change::Breaking, "{report:?}");
    assert_eq!(report.wire_bump, bump, "{report:?}");
    report
}

#[test]
fn types_that_only_a_removed_variant_used_leave_the_wire_with_it() {
    let report = assert_wire(&with_hold(""), &without_hold(""), WireBump::None);
    for gone in ["Kind::Hold removed", "type Op removed", "type Time removed"] {
        assert_breaking(&report, gone);
    }
    // a removed type that uses itself
    let tree = with_hold("").replace("pub ms: u16", "pub ms: u16, pub next: Vec<Time>");
    assert_wire(&tree, &without_hold(""), WireBump::None);
    // what stays may use what stays
    let other = "#[derive_shrink_wrap] pub struct Other { pub it: u8 }";
    assert_wire(&with_hold(other), &without_hold(other), WireBump::None);
}

#[test]
fn a_removed_type_with_another_way_in_breaks_the_wire() {
    // a type that stays used it: its field is another type now
    let other = |ty: &str| format!("#[derive_shrink_wrap] pub struct Other {{ pub it: {ty} }}");
    let report = assert_wire(
        &with_hold(&other("Time")),
        &without_hold(&other("u32")),
        WireBump::Line,
    );
    let time = |f: &&Finding| f.contains("type Time removed");
    assert_eq!(
        report.breaking.iter().find(time).unwrap().rule,
        Rule::Removed
    );
    let op = |f: &&Finding| f.contains("type Op removed");
    let op = report.breaking.iter().find(op).unwrap();
    assert_eq!(op.rule, Rule::TypeOfRemovedVariant);

    // a variant that stays used it
    let kept = with_hold("").replace("at: u8", "at: Time");
    let gone = without_hold("").replace("at: u8", "at: u16");
    assert_wire(&kept, &gone, WireBump::Line);

    // a trait used it, whose item went too
    let api = |item: &str| {
        format!(
            "#[ww_api_root(wire = \"w1.0\")] #[effect(edit)] pub trait Api {{ fn on(); {item} }}"
        )
    };
    assert_wire(
        &with_hold(&api("fn set(time: Time);")),
        &without_hold(&api("")),
        WireBump::Line,
    );
}

/// Nothing in the crate names it, so another crate does: `Extra` itself, and what it uses with it.
#[test]
fn a_removed_type_for_other_crates_breaks_the_wire() {
    let extra = "#[derive_shrink_wrap] pub struct Extra { pub time: Time }";
    let report = assert_wire(&with_hold(extra), &without_hold(""), WireBump::Line);
    for name in ["Extra", "Time"] {
        let removed = |f: &&Finding| f.contains(&format!("type {name} removed"));
        let found = report.breaking.iter().find(removed).unwrap();
        assert_eq!(found.rule, Rule::Removed, "{name}");
    }
    let next = "#[derive_shrink_wrap] pub struct Extra { pub a: u8, pub next: Vec<Extra> }";
    assert_wire(&with_hold(next), &with_hold(""), WireBump::Line);
}

/// Without a catch-all a new reader fails on the variant, so what it carried doesn't matter.
#[test]
fn the_types_of_a_variant_break_with_an_enum_without_a_catch_all() {
    let closed = |src: String| src.replace("ww_repr = u4", "ww_repr = u4, no_future_version");
    let report = assert_wire(
        &closed(with_hold("")),
        &closed(without_hold("")),
        WireBump::Line,
    );
    assert!(
        report
            .breaking
            .iter()
            .all(|f| f.rule != Rule::TypeOfRemovedVariant)
    );
}
