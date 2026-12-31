//! EVO-87: settings groups compared slot by slot, by the rules of `docs/evolution/rules_settings.md`.

use super::*;

const API: &str = r#"
#[ww_api_root(wire = "w1.0")]
#[effect(edit)]
pub trait Api {
    property!(rw level: u8);
}

#[derive(ww_settings::Settings, Clone)]
#[settings(retired(2))]
pub struct User {
    #[setting(slot = 0, default = 10)]
    pub level: u8,
    #[setting(slot = 1, default = ArrayString::new())]
    pub name: ArrayString<16>,
    #[setting(slot = 3, default = false)]
    pub led: bool,
}
"#;

/// [API] with `from` replaced by `to`.
fn with(from: &str, to: &str) -> String {
    assert!(API.contains(from), "{from:?} not in the API");
    API.replace(from, to)
}

fn errors(report: &Report) -> Vec<(Rule, String)> {
    report
        .settings_errors
        .iter()
        .map(|f| (f.rule, f.message.clone()))
        .collect()
}

#[test]
fn unchanged() {
    let report = report(API, API);
    assert_eq!(report.change, Change::None, "{report:?}");
    assert!(report.check_settings().is_ok());
}

#[test]
fn renamed_added_and_retired_are_compatible() {
    let new = with("pub level: u8,", "pub brightness: u8,")
        .replace("retired(2)", "retired(2, 3)")
        .replace(
            "#[setting(slot = 3, default = false)]\n    pub led: bool,",
            "#[setting(slot = 4, default = 0)]\n    pub mode: u8,",
        );
    let report = report(API, &new);
    assert!(report.check_settings().is_ok(), "{:?}", errors(&report));
    for expected in [
        "settings User: slot 0 (level) renamed to brightness",
        "settings User: slot 3 (led) removed, its slot retired",
        "settings User: slot 4 (mode) added",
    ] {
        assert!(
            report.compatible.iter().any(|c| c == expected),
            "{expected}: {:?}",
            report.compatible
        );
    }
    assert_eq!(report.change, Change::Compatible, "{report:?}");
}

#[test]
fn removed_without_retiring() {
    let new = with(
        "    #[setting(slot = 3, default = false)]\n    pub led: bool,\n",
        "",
    );
    let report = report(API, &new);
    let errors = errors(&report);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, Rule::SettingSlot);
    assert!(
        errors[0]
            .1
            .contains("slot 3 (led) removed without retiring"),
        "{errors:?}"
    );
    assert!(report.check_settings().is_err());
}

#[test]
fn new_field_on_a_retired_slot() {
    let new = with("retired(2)", "retired()").replace(
        "pub led: bool,\n",
        "pub led: bool,\n    #[setting(slot = 2, default = 0)]\n    pub mode: u8,\n",
    );
    let report = report(API, &new);
    let errors = errors(&report);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, Rule::SettingSlot);
    assert!(
        errors[0]
            .1
            .contains("slot 2 (mode) added on a retired slot"),
        "{errors:?}"
    );
}

#[test]
fn un_retired() {
    let report = report(API, &with("#[settings(retired(2))]\n", ""));
    let errors = errors(&report);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, Rule::SettingSlot);
    assert!(errors[0].1.contains("slot 2 un-retired"), "{errors:?}");
}

#[test]
fn type_changes() {
    // a raised max length reads every record stored before
    let raised = report(API, &with("ArrayString<16>", "ArrayString<32>"));
    assert!(raised.check_settings().is_ok(), "{:?}", errors(&raised));
    let lowered = report(API, &with("ArrayString<16>", "ArrayString<8>"));
    let errors_lowered = errors(&lowered);
    assert_eq!(errors_lowered.len(), 1, "{errors_lowered:?}");
    assert_eq!(errors_lowered[0].0, Rule::SettingType);
    assert!(
        errors_lowered[0].1.contains("a max length change"),
        "{errors_lowered:?}"
    );

    let report = report(API, &with("pub led: bool,", "pub led: u16,"));
    let errors = errors(&report);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, Rule::SettingType);
    assert!(
        errors[0].1.starts_with("settings User: slot 3 (led): "),
        "{errors:?}"
    );
}

#[test]
fn changed_default_is_a_note() {
    let report = report(
        API,
        &with("slot = 0, default = 10", "slot = 0, default = 20"),
    );
    assert!(report.check_settings().is_ok(), "{:?}", errors(&report));
    assert!(
        report
            .notes
            .iter()
            .any(|n| n
                .starts_with("settings User: slot 0 (level): default changed from `10` to `20`")),
        "{:?}",
        report.notes
    );
}

#[test]
fn groups_added_and_removed() {
    let renamed = with("pub struct User", "pub struct Factory");
    let report = report(API, &renamed);
    assert!(
        report
            .compatible
            .iter()
            .any(|c| c == "settings group Factory added"),
        "{report:?}"
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.starts_with("settings group User removed")),
        "{:?}",
        report.warnings
    );
}

/// On w0 nothing stored is promised to be read again: the differences are information.
#[test]
fn design_line_is_information() {
    let old = wire(API, "w0.0");
    let new = wire(&with("#[settings(retired(2))]\n", ""), "w0.0");
    let report = report(&old, &new);
    assert_eq!(report.settings_errors.len(), 1, "{report:?}");
    assert!(report.check_settings().is_ok());
}

#[test]
fn diff_by_slot() {
    let new = with("pub level: u8,", "pub brightness: u8,")
        .replace("slot = 0, default = 10", "slot = 0, default = 20")
        .replace("retired(2)", "retired(2, 3)")
        .replace(
            "    #[setting(slot = 3, default = false)]\n    pub led: bool,\n",
            "",
        );
    let differences = diff(&load("0.1.0", API), &load("0.1.0", &new)).unwrap();
    let changed = |path: &str, what, old: &str, new: &str| Difference::Changed {
        path: path.into(),
        what,
        old: old.into(),
        new: new.into(),
    };
    assert_eq!(
        differences,
        [
            changed("settings User", "retired", "2", "2, 3"),
            changed("settings User: slot 0", "name", "level", "brightness"),
            changed("settings User: slot 0", "default", "10", "20"),
            Difference::Removed {
                path: "settings User: slot 3".into(),
                definition: "led: bool".into(),
            },
        ]
    );
}
