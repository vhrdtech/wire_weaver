//! A property that gains `+observe` (EVO-118): an addition on the wire line, an older device refuses to observe it and
//! does the rest. Losing it, and another `+batched`, stay breaks.

use super::*;

/// An API at `wire` with the accesses of two properties, the second one in a level of its own.
fn api(wire: &str, status: &str, bus_load: &str) -> ApiBundleOwned {
    let source = format!(
        r#"
    #[ww_api_root(wire = "{wire}")]
    #[effect(edit)]
    pub trait Api {{
        property!({status} status: u8);
        ww_impl!(bus: Bus);
    }}

    #[ww_trait]
    #[effect(edit)]
    pub trait Bus {{
        property!({bus_load} load: u16);
    }}
"#
    );
    load("0.1.0", &source)
}

#[test]
fn gained_observe_is_a_new_revision() {
    let old = api("w1.0", "ro", "rw");
    let new = api("w1.1", "ro+observe", "rw+observe+batched");
    let report = compare(&old, &new).unwrap();
    assert!(report.breaking.is_empty(), "{report:#?}");
    assert_eq!(report.change, Change::Compatible, "{report:#?}");
    let note = "+observe added (an older device refuses to observe it, reading it works)";
    for property in ["Api::status", "Bus::load"] {
        let message = format!("{property}: {note}");
        let count = report.compatible.iter().filter(|m| **m == message).count();
        assert_eq!(count, 1, "{message}\n{report:#?}");
    }
    // an addition: the wire version must say so
    let forgotten = compare(&old, &api("w1.0", "ro+observe", "rw")).unwrap();
    assert_eq!(forgotten.wire_bump, WireBump::Revision, "{forgotten:#?}");
}

#[test]
fn lost_observe_and_other_batching_break() {
    let observed = api("w1.0", "ro+observe", "rw+observe+batched");
    for (new, message) in [
        (api("w1.0", "ro", "rw+observe+batched"), "status"),
        (api("w1.0", "ro+observe", "rw"), "load"),
        (api("w1.0", "ro+observe", "rw+observe"), "load"),
        (
            api("w1.0", "ro+observe+batched", "rw+observe+batched"),
            "status",
        ),
    ] {
        let report = compare(&observed, &new).unwrap();
        assert_eq!(report.change, Change::Breaking, "{report:#?}");
        let breaks = format!("{:?}", report.breaking);
        assert!(breaks.contains(message), "{breaks}");
    }
}
