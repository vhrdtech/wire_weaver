//! `#[staged]` on a property (API-66): the bytes of a write stay the same, when it takes effect doesn't, so adding
//! and removing it break clients of the other version.

use super::*;

fn api(attr: &str) -> String {
    format!(
        r#"
    #[ww_api_root(wire = "w1.0")]
    #[effect(edit)]
    pub trait Api {{
        {attr} property!(rw duty: u16);
    }}
"#
    )
}

#[test]
fn staged_added_or_removed_breaks() {
    let direct = load("0.1.0", &api(""));
    let staged = load("0.1.0", &api("#[staged]"));
    for (old, new, message) in [
        (
            &direct,
            &staged,
            "a write applies at once on the old version, waits for a commit on the new version",
        ),
        (
            &staged,
            &direct,
            "a write waits for a commit on the old version, applies at once on the new version",
        ),
    ] {
        let report = compare(old, new).unwrap();
        assert_eq!(report.change, Change::Breaking, "{report:#?}");
        let breaks = format!("{:?}", report.breaking);
        assert!(breaks.contains(message), "{breaks}");
    }
    let report = compare(&staged, &staged).unwrap();
    assert_eq!(report.change, Change::None, "{report:#?}");
}
