//! `ww api trait`: the source of an API crate, printed from its model (SRV-128).
//!
//! The inverse of the crate walker (`wire_weaver_core::transform`): walked again, the printed crate gives the model it
//! was printed from. Whatever the model doesn't tell, such as the value of a field's default, is a note; whatever has
//! no spelling in a trait is an error that names it.
//!
//! The model comes from a device, so every name and text in it is checked before it becomes source ([names]).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::{Context, Result, anyhow, bail};
use wire_weaver_client::ww_self::{ApiBundleOwned, ApiLevelLocationOwned, ApiLevelOwned, generics};

mod bus;
mod command;
mod items;
mod manifest;
mod markers;
mod names;
mod types;

pub(super) use command::trait_command;
pub use manifest::Dependency;
use types::{Def, Printer};

/// The source of an API crate.
#[derive(Debug, Clone)]
pub struct PrintedCrate {
    /// The crate's name, the device's own.
    pub name: String,
    /// `Cargo.toml`
    pub manifest: String,
    /// `src/lib.rs`, formatted by rustfmt.
    pub lib_rs: String,
    /// The crates in the manifest's `[dependencies]`, but for `enumset`.
    pub dependencies: Vec<Dependency>,
    /// What the model doesn't tell, for a person to look at.
    pub notes: Vec<String>,
}

/// One module of the printed crate.
#[derive(Default)]
struct Module {
    text: String,
    own: names::Own,
    modules: BTreeMap<String, Module>,
}

/// Prints the crate of `bundle`'s root trait: its traits, types and markers. Definitions of other crates are named,
/// not printed.
///
/// `bundle` is a model as a device sends it, with what it left out put back, and not prepared by
/// [generics::prepare]: a generic type is printed as one.
///
/// # Errors
///
/// The model is malformed, or has something that a trait can't say or this command can't find: a type left out that
/// no snapshot has, a codec, a name that isn't one. The error names it.
pub fn print(bundle: &ApiBundleOwned) -> Result<PrintedCrate> {
    generics::validate(bundle).context("the API model is malformed")?;
    let mut printer = Printer::new(bundle);
    let krate = bundle.crate_version(printer.root)?;
    let mut root = Module::default();
    traits(&mut printer, &mut root)?;
    definitions(&mut printer, &mut root)?;
    aliases(&printer, &mut root)?;
    if bundle.wire.is_none() {
        printer.note("the device doesn't say its wire version: set it in Cargo.toml".to_owned());
    }
    if bundle
        .settings
        .as_ref()
        .is_some_and(|groups| !groups.is_empty())
    {
        printer.note(
            "the settings groups of the snapshot are not part of the API and not printed"
                .to_owned(),
        );
    }
    let dependencies = printer.dependencies()?;
    let body = root.finish()?;
    let is_set_enum = body.contains("enumset::EnumSetType");
    let source = format!(
        "//! The API `{}`, printed by `ww api trait` from the description a device gives of itself.\n\
         #![cfg_attr(not(feature = \"std\"), no_std)]\n\n{body}",
        krate.crate_id
    );
    Ok(PrintedCrate {
        name: krate.crate_id.clone(),
        manifest: manifest::manifest(bundle, krate, &dependencies, is_set_enum)?,
        lib_rs: super::scaffold::rustfmt(source)?,
        dependencies,
        notes: printer.notes,
    })
}

/// The root trait and the crate's other ones, all at the crate's root: the model doesn't say in which module they are.
fn traits<'b>(printer: &mut Printer<'b>, root: &mut Module) -> Result<()> {
    let bundle = printer.bundle;
    let mut args = vec![];
    if let Some(detail) = &bundle.detail {
        args.push(format!("detail = {}", printer.ty(detail, &[])?));
    }
    if let Some(short_name) = &bundle.short_name {
        args.push(format!("short_name = {short_name:?}"));
    }
    let macro_name = if bundle.bus.is_some() {
        "chorus_bus"
    } else {
        "ww_api_root"
    };
    let head = if args.is_empty() {
        format!("#[{macro_name}]")
    } else {
        format!("#[{macro_name}({})]", args.join(", "))
    };
    let tail = match &bundle.bus {
        Some(bus) => printer.bus(bus)?,
        None => String::new(),
    };
    let omitted = bundle.root_omitted.as_deref().unwrap_or_default();
    printer.note_omitted(
        &bundle.root.trait_name,
        &bundle.root,
        omitted.iter().map(|id| id.0),
    );
    root.add_trait(&bundle.root)?;
    root.text
        .push_str(&printer.level(&bundle.root, &head, &tail)?);
    // the model has a trait once for each `ww_impl!` of it
    let mut printed = BTreeMap::new();
    for location in &bundle.traits {
        let ApiLevelLocationOwned::InLine { level, .. } = location else {
            continue;
        };
        if level.crate_idx.0 != printer.root {
            continue;
        }
        let text = printer.level(level, "#[ww_trait]", "")?;
        if printed.get(&level.trait_name) == Some(&text) {
            continue;
        }
        root.add_trait(level)?;
        write!(root.text, "\n{text}")?;
        printed.insert(level.trait_name.clone(), text);
    }
    Ok(())
}

/// The crate's own types and markers, each in its module.
fn definitions<'b>(printer: &mut Printer<'b>, root: &mut Module) -> Result<()> {
    for (idx, def) in printer.own_definitions() {
        let ident = types::own_name(def.ident())?;
        let path = printer.path_of(printer.root, def.modules(), def.ident())?;
        let moved = moved_from(printer, &def)?;
        let mut text = match &def {
            Def::Struct(item) => match item.marker() {
                Some(marker) => {
                    let head = format!("{}{moved}", names::docs(&item.docs));
                    printer.marker(&item.ident, &head, marker)?
                }
                None => {
                    let text = printer.item_struct(item)?;
                    format!("{moved}{text}")
                }
            },
            Def::Enum(item) => {
                let text = printer.item_enum(idx, item)?;
                format!("{moved}{text}")
            }
        };
        if printer.errors.contains(&idx) {
            let lifetime = if def.is_lifetime(printer.bundle)? {
                "<'i>"
            } else {
                ""
            };
            write!(text, "api_error!({ident}{lifetime});\n")?;
        }
        let mut module = &mut *root;
        for name in def.modules() {
            let name = names::ident(name)?;
            module.own.taken.insert(name.clone());
            module = module.modules.entry(name).or_default();
        }
        if module.own.taken.contains(&ident)
            || module.own.paths.insert(path, ident.clone()).is_some()
        {
            bail!(
                "the API has two definitions named {ident} that this command would put into one module"
            );
        }
        write!(module.text, "\n{text}")?;
    }
    Ok(())
}

/// `#[moved_from(old_crate::Name)]` for each earlier place of a type that a snapshot records.
fn moved_from(printer: &Printer<'_>, def: &Def<'_>) -> Result<String> {
    let own = printer.bundle.crate_name(printer.root)?;
    let name = def.qualified();
    let moved = printer.bundle.moved_types.iter().flatten();
    let mut out = String::new();
    for moved in moved.filter(|moved| moved.crate_version.crate_id == own && moved.name == name) {
        for from in &moved.from {
            let krate = if from.crate_id == own {
                "crate".to_owned()
            } else {
                names::crate_ident(&from.crate_id)?
            };
            let path = from
                .name
                .split("::")
                .map(names::ident)
                .collect::<Result<Vec<_>>>()?;
            writeln!(out, "#[moved_from({krate}::{})]", path.join("::"))?;
        }
    }
    Ok(out)
}

fn aliases(printer: &Printer<'_>, root: &mut Module) -> Result<()> {
    for (name, ty) in &printer.aliases {
        if !root.own.taken.insert(name.clone()) {
            bail!("the type `{name}` that a value of the API names is also a trait or a module");
        }
        write!(
            root.text,
            "\n/// Named by the values of `#[safe(..)]` or `#[default = ..]` above.\npub type {name} = {ty};\n"
        )?;
    }
    Ok(())
}

impl Module {
    fn add_trait(&mut self, level: &ApiLevelOwned) -> Result<()> {
        let name = types::own_name(&level.trait_name)?;
        if !self.own.taken.insert(name.clone()) {
            return Err(anyhow!(
                "the API has two different traits named {name}, and doesn't say in which modules they are"
            ));
        }
        Ok(())
    }

    /// The module's `use` lines, its text with every path resolved, and its modules.
    fn finish(&self) -> Result<String> {
        let (uses, text) = names::finish(&self.text, &self.own)?;
        let mut out = String::new();
        // a module of markers alone has nothing of the prelude
        let words = [
            "#[ww_",
            "#[chorus_bus",
            "#[derive_shrink_wrap",
            "wire_hash::",
            "api_error!",
        ];
        if words.iter().any(|word| text.contains(word)) {
            out.push_str("use ww_api::prelude::*;\n");
        }
        write!(out, "{uses}\n{text}")?;
        for (name, module) in &self.modules {
            write!(out, "\npub mod {name} {{\n{}}}\n", module.finish()?)?;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A trait and a struct of one name can only come from two modules, which the model doesn't tell for a trait.
    #[test]
    fn a_name_twice_is_refused() {
        let mut module = Module::default();
        module.own.taken = std::collections::BTreeSet::from(["Flow".to_owned()]);
        let level = ApiLevelOwned {
            docs: vec![],
            crate_idx: shrink_wrap::UNib32(0),
            trait_name: "Flow".to_owned(),
            items: vec![],
            compact_id: None,
            meta: None,
        };
        let error = module.add_trait(&level).unwrap_err().to_string();
        assert!(error.contains("two different traits named Flow"), "{error}");
    }
}
