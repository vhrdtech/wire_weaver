//! A root's short product name (`#[ww_api_root(short_name = "pw")]`, API-81): declaring, changing and removing it are
//! listed as compatible, the wire stays the same.

use super::*;

fn api(root_args: &str) -> String {
    format!(
        r#"
    #[ww_api_root({root_args})]
    #[effect(read)]
    pub trait Api {{
        fn read() -> u32;
    }}
"#
    )
}

#[test]
fn short_name_changes_are_listed_as_compatible() {
    let none = load("0.1.0", &api(r#"wire = "w1.0""#));
    let pw = load("0.1.0", &api(r#"wire = "w1.0", short_name = "pw""#));
    let px = load("0.1.0", &api(r#"wire = "w1.0", short_name = "px""#));
    assert_eq!(pw.short_name.as_deref(), Some("pw"));
    for (old, new, listed) in [
        (&none, &pw, "short name `pw` declared"),
        (&pw, &px, "short name `pw` -> `px`"),
        (&pw, &none, "short name `pw` removed"),
    ] {
        let report = compare(old, new).unwrap();
        assert_eq!(report.change, Change::Compatible, "{report:#?}");
        assert_eq!(report.compatible, [listed]);
        assert_eq!(report.wire_bump, WireBump::None, "{report:#?}");
    }
    let report = compare(&pw, &pw).unwrap();
    assert!(report.compatible.is_empty(), "{report:#?}");
}
