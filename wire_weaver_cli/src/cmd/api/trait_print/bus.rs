//! The items of a Chorus bus after its roles: groups, sync points, liveliness and the schedule.

use anyhow::{Context, Result, anyhow, bail};
use shrink_wrap::UNib32;
use wire_weaver_client::ww_self::{
    ApiItemKindOwned, ApiItemOwned, ApiLevelLocationOwned, ApiLevelOwned, BusApiOwned,
};

use super::{names, types::Printer};

impl<'b> Printer<'b> {
    /// `group!`, `sync!`, `liveliness!` and `schedule!` of `bus`.
    pub fn bus(&mut self, bus: &'b BusApiOwned) -> Result<String> {
        let mut out = String::new();
        for group in &bus.groups {
            let name = names::ident(&group.ident)?;
            let (_, level) = self
                .role(group.role)
                .with_context(|| format!("the group {name}"))?;
            let array = if group.count.0 == 1 {
                String::new()
            } else {
                format!("[{}]", group.count.0)
            };
            out.push_str(&docs(&group.docs));
            out.push_str(&format!(
                "group!({name}{array}: {}, members = {});\n",
                self.trait_path(level)?,
                group.members.0
            ));
        }
        for point in &bus.sync_points {
            let name = names::ident(&point.ident)?;
            let mut staged = vec![];
            for item in &point.staged {
                let (role, level) = self
                    .role(item.role)
                    .with_context(|| format!("the sync point {name}"))?;
                staged.push(self.path(&role.ident, level, &item.path)?);
            }
            out.push_str(&docs(&point.docs));
            out.push_str(&format!("sync!({name}: {});\n", staged.join(", ")));
        }
        for liveliness in bus.liveliness() {
            let (role, _) = self
                .role(liveliness.role)
                .context("the liveliness of a role")?;
            out.push_str(&docs(&liveliness.docs));
            out.push_str(&format!(
                "liveliness!({}, within = {});\n",
                names::ident(&role.ident)?,
                period(liveliness.within.get())
            ));
        }
        if let Some(schedule) = &bus.schedule {
            let name = names::ident(&schedule.ident)?;
            let data = schedule
                .data
                .map(|rate| format!(" / {}", bit_rate(rate.get())))
                .unwrap_or_default();
            let mut args = vec![
                name.clone(),
                format!("every = {}", period(schedule.every.get())),
                format!("at_least = {}{data}", bit_rate(schedule.nominal.get())),
            ];
            for item in &schedule.items {
                let group = bus.groups.get(item.group.0 as usize).ok_or_else(|| {
                    anyhow!("the schedule {name} has an item of group {}", item.group.0)
                })?;
                let (_, level) = self.role(group.role)?;
                let keep = if item.keep { "keep " } else { "" };
                args.push(format!(
                    "{keep}{}",
                    self.path(&group.ident, level, &item.path)?
                ));
            }
            out.push_str(&docs(&schedule.docs));
            out.push_str(&format!("schedule!({});\n", args.join(", ")));
        }
        Ok(out)
    }

    /// The role with this id: the item of the root and its trait.
    fn role(&self, id: UNib32) -> Result<(&'b ApiItemOwned, &'b ApiLevelOwned)> {
        let bundle = self.bundle;
        let item = bundle.root.items.iter().find(|item| item.id == id);
        let item = item.ok_or_else(|| anyhow!("the bus has no role {}", id.0))?;
        Ok((item, self.level_of(item)?))
    }

    fn level_of(&self, item: &ApiItemOwned) -> Result<&'b ApiLevelOwned> {
        let bundle = self.bundle;
        let ApiItemKindOwned::Trait { trait_idx, .. } = &item.kind else {
            bail!("{} is not a trait", item.ident);
        };
        match bundle.traits.get(trait_idx.0 as usize) {
            Some(ApiLevelLocationOwned::InLine { level, .. }) => Ok(level),
            _ => bail!("the model has no definition of the trait of {}", item.ident),
        }
    }

    fn trait_path(&mut self, level: &ApiLevelOwned) -> Result<String> {
        if level.crate_idx.0 == self.root {
            return names::ident(&level.trait_name);
        }
        self.path_of(level.crate_idx.0, &[], &level.trait_name)
    }

    /// `joint.limits.max`: the item that the ids `path` lead to from `level`, after `first`.
    fn path(&self, first: &str, level: &'b ApiLevelOwned, path: &[UNib32]) -> Result<String> {
        let mut segments = vec![names::ident(first)?];
        let mut level = Some(level);
        for id in path {
            let item = level.and_then(|level| level.items.iter().find(|item| item.id == *id));
            let item =
                item.ok_or_else(|| anyhow!("{} has no item {}", segments.join("."), id.0))?;
            segments.push(names::ident(&item.ident)?);
            level = self.level_of(item).ok();
        }
        Ok(segments.join("."))
    }
}

/// The docs of a bus item are one string in the model.
fn docs(docs: &str) -> String {
    if docs.is_empty() {
        return String::new();
    }
    names::docs(&docs.split('\n').map(str::to_owned).collect::<Vec<_>>())
}

fn period(micros: u32) -> String {
    match micros {
        us if us > 0 && us % 1_000_000 == 0 => format!("{} s", us / 1_000_000),
        us if us > 0 && us % 1_000 == 0 => format!("{} ms", us / 1_000),
        us => format!("{us} us"),
    }
}

fn bit_rate(bits: u32) -> String {
    match bits {
        rate if rate > 0 && rate % 1_000_000 == 0 => format!("{} Mbit/s", rate / 1_000_000),
        rate if rate > 0 && rate % 1_000 == 0 => format!("{} kbit/s", rate / 1_000),
        rate => format!("{rate} bit/s"),
    }
}
