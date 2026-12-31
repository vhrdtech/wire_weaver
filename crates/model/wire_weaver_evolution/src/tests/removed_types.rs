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

/// A crate that says in its manifest which types left with a variant.
struct Declaring {
    dir: PathBuf,
}

/// `Granted` answers `Kind::Hold`, and only its docs say so: with `Record` in it, nothing names it.
const ANSWER: &str = "#[derive_shrink_wrap] pub struct Granted { pub record: Record }
    #[derive_shrink_wrap] pub struct Record { pub reason: u8 }";
const HOLD_WITH_GRANTED: &str = r#""Kind::Hold" = ["Granted"]"#;

impl Declaring {
    fn new(name: &str) -> Self {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/ww_evolution_tests")
            .join(format!("removed_with_{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        Declaring { dir }
    }

    fn write(&self, version: &str, src: &str, removed_with: &str) -> &Self {
        let manifest = format!(
            "[package]\nname = \"test_api\"\nversion = \"{version}\"\nedition = \"2024\"\npublish = false\n\n\
             [package.metadata.wire_weaver]\nwire = \"w1.0\"\n\n\
             [package.metadata.wire_weaver.removed_with]\n{removed_with}\n"
        );
        std::fs::write(self.dir.join("Cargo.toml"), manifest).unwrap();
        let src = format!("use ww_api::prelude::*;\n{src}");
        std::fs::write(self.dir.join("src/lib.rs"), src).unwrap();
        self
    }

    fn save(&self) -> Result<Vec<Saved>, String> {
        Check::new(&self.dir).save(false)
    }

    /// The verdict on the source, or why it can't be checked.
    fn check(&self) -> Result<String, String> {
        Check::new(&self.dir).run()?.verdict()
    }
}

impl Drop for Declaring {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn assert_refused(result: Result<String, String>, reason: &str) {
    let refused = result.unwrap_err();
    assert!(refused.contains(reason), "`{refused}` has no `{reason}`");
}

#[test]
fn a_crate_names_the_answers_that_left_with_a_variant() {
    let c = Declaring::new("answers");
    c.write("0.1.0", &with_hold(ANSWER), "").save().unwrap();
    // without a word from the crate, other crates may still use them
    c.write("0.2.0", &without_hold(""), "");
    assert!(c.save().unwrap_err().contains("type Granted removed"));

    c.write("0.2.0", &without_hold(""), HOLD_WITH_GRANTED);
    c.save().unwrap();
    // the saved pair says the same as the source did
    let snapshots = c.dir.join(snapshot_files::SNAPSHOTS_DIR);
    let saved = Check::new(snapshots.join("test_api_0_2_0.ron")).run();
    let saved = saved.unwrap();
    saved.verdict().unwrap();
    assert!(!saved.to_string().contains("has no use here"), "{saved}");

    // the release after: the entry stays allowed, with a note
    c.write("0.3.0", &without_hold(""), HOLD_WITH_GRANTED);
    let next = Check::new(&c.dir).run().unwrap();
    next.verdict().unwrap();
    assert!(next.to_string().contains("has no use here"), "{next}");
    c.save().unwrap();
}

#[test]
fn a_wrong_word_about_a_removed_type_is_refused() {
    let c = Declaring::new("wrong");
    let user = "#[derive_shrink_wrap] pub struct Other { pub it: Record }";
    c.write("0.1.0", &with_hold(&format!("{ANSWER}{user}")), "");
    c.save().unwrap();
    let gone = without_hold("#[derive_shrink_wrap] pub struct Other { pub it: u8 }");
    let check = |src: &str, removed_with: &str| c.write("0.2.0", src, removed_with).check();

    let misspelled = check(&gone, r#""Kind::Hodl" = ["Granted"]"#);
    assert_refused(misspelled, "no saved snapshot has the variant `Kind::Hodl`");
    let misspelled = check(&gone, r#""Kind::Hold" = ["Grant"]"#);
    assert_refused(misspelled, "no saved snapshot has the type `Grant`");
    let still = check(&with_hold(&format!("{ANSWER}{user}")), HOLD_WITH_GRANTED);
    assert_refused(still, "the variant `Kind::Hold` is still there");
    let still = check(&format!("{gone}{ANSWER}"), HOLD_WITH_GRANTED);
    assert_refused(still, "the type `Granted` is still there");
    let used = check(&gone, r#""Kind::Hold" = ["Granted", "Record"]"#);
    assert_refused(used, "the type `Record` was also used elsewhere");
    let closed = gone.replace("ww_repr = u4", "ww_repr = u4, no_future_version");
    assert_refused(check(&closed, HOLD_WITH_GRANTED), "`Kind` has no catch-all");
    let malformed = check(&gone, r#""Kind::Hold" = "Granted""#);
    assert_refused(malformed, "expected the removed types");
    // what else uses a type is no concern of the entry that doesn't name it: it is a wire break of its own
    assert_refused(check(&gone, HOLD_WITH_GRANTED), "type Record removed");
}
