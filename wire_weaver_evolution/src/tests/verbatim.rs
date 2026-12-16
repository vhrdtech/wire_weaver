//! EVO-104: the checker compares a `ww_api::Verbatim<T>` field as the `T` it holds the bytes of.

use super::*;

/// A log whose entries hold their change as `change`, a `Change` with `extra` appended.
fn log(change: &str, extra: &str) -> ApiBundleOwned {
    let ww_api = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ww_api");
    let dependencies = format!(
        "ww_api = {{ path = {:?} }}\n",
        ww_api.canonicalize().unwrap()
    );
    let lib_rs = format!(
        "use ww_api::prelude::*;
         #[ww_api_root(wire = \"w1.0\")]
         #[effect(edit)]
         pub trait Api {{ property!(ro last: Logged<'i>); }}
         #[derive_shrink_wrap(owned)] pub struct Logged<'i> {{ pub change: {change}, pub hash: [u8; 32] }}
         #[derive_shrink_wrap(owned)] pub struct Change<'i> {{ pub what: &'i str, {extra} }}
         pub type ChangeBytes<'i> = Verbatim<'i, Change<'i>>;
         pub type ChangeBytesOwned = VerbatimOwned<ChangeOwned>;"
    );
    load_with("0.1.0", &lib_rs, &dependencies)
}

#[test]
fn verbatim_in_place_of_its_value_changes_nothing() {
    let (plain, verbatim) = (log("Change<'i>", ""), log("ChangeBytes<'i>", ""));
    for (old, new) in [(&plain, &verbatim), (&verbatim, &plain)] {
        let report = compare(old, new).unwrap();
        assert_eq!(report.change, Change::None, "{report:#?}");
    }
}

#[test]
fn the_value_inside_is_checked() {
    let old = log("ChangeBytes<'i>", "");
    let appended = log("ChangeBytes<'i>", "#[default = 0] pub priority: u8,");
    let report = compare(&old, &appended).unwrap();
    assert_eq!(report.change, Change::Compatible, "{report:#?}");
    let no_default = log("ChangeBytes<'i>", "pub priority: u8,");
    let report = compare(&old, &no_default).unwrap();
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
}
