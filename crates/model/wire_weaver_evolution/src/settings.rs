//! Settings groups compared slot by slot (EVO-87), by the rules of `docs/evolution/rules_settings.md`: a stored record
//! names each value by its slot, and outlives the firmware that wrote it, so a slot's meaning never changes. What
//! breaks a rule is an error no version bump fixes ([Report::settings_errors](crate::Report::settings_errors)).

use std::collections::BTreeMap;

use ww_self::{FieldOwned, SettingsGroupOwned};

use crate::Checker;
use crate::compat::fields;
use crate::rule::{Finding, Rule};

/// A group's fields by slot, each with its default as written in the source.
pub(crate) fn slots(group: &SettingsGroupOwned) -> BTreeMap<u32, (&FieldOwned, &str)> {
    fields(&group.def.fields)
        .iter()
        .zip(
            group
                .defaults
                .iter()
                .map(String::as_str)
                .chain(std::iter::repeat("")),
        )
        .filter_map(|(field, default)| Some((field.slot?.0, (field, default))))
        .collect()
}

/// Settings groups by their path in the crate (`store::UserSettings`).
pub(crate) fn groups(
    groups: &Option<Vec<SettingsGroupOwned>>,
) -> BTreeMap<String, &SettingsGroupOwned> {
    groups
        .iter()
        .flatten()
        .map(|group| (group.def.qualified_name(), group))
        .collect()
}

/// `slot 0 (meter_window)`.
fn slot_name(slot: u32, field: &FieldOwned) -> String {
    match &field.ident {
        Some(ident) => format!("slot {slot} ({ident})"),
        None => format!("slot {slot}"),
    }
}

impl Checker<'_> {
    /// Each settings group of the old version against the one of the same path in the new version.
    pub(crate) fn compare_settings(&mut self) {
        let old_groups = groups(&self.old.settings);
        let new_groups = groups(&self.new.settings);
        for (name, old) in &old_groups {
            match new_groups.get(name) {
                Some(new) => self.compare_group(name, old, new),
                None => self.warnings.push(format!(
                    "settings group {name} removed: records a device stored keep its slots, and a later group of \
                     this name must not give them another meaning"
                )),
            }
        }
        for name in new_groups.keys() {
            if !old_groups.contains_key(name) {
                self.compatible.push(format!("settings group {name} added"));
            }
        }
    }

    fn compare_group(&mut self, name: &str, old: &SettingsGroupOwned, new: &SettingsGroupOwned) {
        let (old_slots, new_slots) = (slots(old), slots(new));
        let retired =
            |group: &SettingsGroupOwned, slot: u32| group.retired.iter().any(|r| r.0 == slot);
        for (&slot, &(old_field, old_default)) in &old_slots {
            let path = format!("settings {name}: {}", slot_name(slot, old_field));
            let Some(&(new_field, new_default)) = new_slots.get(&slot) else {
                match retired(new, slot) {
                    true => self.compatible.push(format!("{path} removed, its slot retired")),
                    false => self.settings_error(Rule::SettingSlot, format!(
                        "{path} removed without retiring its slot: list it in #[settings(retired({slot}))]"
                    )),
                }
                continue;
            };
            if old_field.ident != new_field.ident {
                self.compatible.push(format!(
                    "{path} renamed to {}",
                    new_field.ident.as_deref().unwrap_or("?")
                ));
            }
            let missing = self.missing.len();
            let (finding, raised) = self.check_both_ways(&path, &old_field.ty, &new_field.ty);
            // a stored value is read by its own type, not by a wire revision: a raised max length needs none
            for msg in raised {
                self.compatible
                    .push(format!("{path}: max length raised ({msg})"));
            }
            if self.missing.len() == missing
                && let Some(finding) = finding
            {
                self.settings_errors.push(Finding::with_root(
                    Rule::SettingType,
                    format!(
                        "{path}: {} (a {} change; give the field a new slot and retire this one)",
                        finding.message,
                        rule_name(finding.rule)
                    ),
                    finding.root,
                ));
            }
            if old_default != new_default {
                self.settings_notes.push(format!(
                    "{path}: default changed from `{old_default}` to `{new_default}`, which every device that never \
                     set it takes (docs/evolution/rules_settings.md#changing-a-default)"
                ));
            }
        }
        for (&slot, &(new_field, _)) in &new_slots {
            if old_slots.contains_key(&slot) {
                continue;
            }
            let path = format!("settings {name}: {}", slot_name(slot, new_field));
            match retired(old, slot) {
                true => self.settings_error(
                    Rule::SettingSlot,
                    format!("{path} added on a retired slot: records may hold the removed field's value there"),
                ),
                false => self.compatible.push(format!("{path} added")),
            }
        }
        for slot in &old.retired {
            if !retired(new, slot.0) && !new_slots.contains_key(&slot.0) {
                self.settings_error(
                    Rule::SettingSlot,
                    format!(
                        "settings {name}: slot {} un-retired: keep it in #[settings(retired(..))]",
                        slot.0
                    ),
                );
            }
        }
    }

    fn settings_error(&mut self, rule: Rule, message: String) {
        self.settings_errors.push(Finding::new(rule, message));
    }
}

/// The type rule a slot's change broke, by the name the docs give it.
fn rule_name(rule: Rule) -> &'static str {
    match rule {
        Rule::Meaning => "meaning",
        Rule::Bound => "bound",
        Rule::MaxLen => "max length",
        _ => "type",
    }
}
