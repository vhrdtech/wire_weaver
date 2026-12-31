//! The `Cargo.toml` of the printed crate.

use std::fmt::Write as _;

use anyhow::{Result, bail};
use wire_weaver_client::{ww_self::ApiBundleOwned, ww_version::FullVersionOwned};

use super::{
    names,
    types::{Printer, version},
};

const WIRE_WEAVER: &str = "https://github.com/vhrdtech/wire_weaver";
const WW_BASE: &str = "https://github.com/vhrdtech/ww_base";
const WW_STDLIB: &str = "https://github.com/vhrdtech/ww_stdlib";

/// Crates of the base repository.
const BASE_CRATES: &[&str] = &[
    "ww_crc",
    "ww_date_time",
    "ww_error",
    "ww_global",
    "ww_keyed",
    "ww_numeric",
    "ww_si",
    "ww_usb_id",
    "ww_version",
];

/// Crates of the framework's repository whose types or traits an API can name.
const FRAMEWORK_CRATES: &[&str] = &[
    "ww_api",
    "ww_arming",
    "ww_chorus_api",
    "ww_client_server",
    "ww_dns_sd",
    "ww_hub_api",
    "ww_link",
    "ww_self",
    "ww_stream",
    "ww_tap",
    "ww_timebase",
    "ww_trace_context",
];

/// A dependency of the printed crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    /// The name of the crate.
    pub name: String,
    /// The version the device was built with, when its description has it.
    pub version: Option<String>,
    /// The Git repository it comes from; `None` for a crate this command doesn't know, taken by its version.
    pub git: Option<&'static str>,
    /// The features the printed source needs.
    pub features: Vec<&'static str>,
}

impl Dependency {
    fn new(name: &str, krate: Option<&FullVersionOwned>, features: Vec<&'static str>) -> Self {
        let git = if BASE_CRATES.contains(&name) {
            Some(WW_BASE)
        } else if FRAMEWORK_CRATES.contains(&name) {
            Some(WIRE_WEAVER)
        } else if name.starts_with("ww_") {
            Some(WW_STDLIB)
        } else {
            None
        };
        Dependency {
            name: name.to_owned(),
            version: krate.map(version),
            git,
            features,
        }
    }

    fn line(&self) -> String {
        let mut keys = vec![];
        match self.git {
            Some(git) => keys.push(format!("git = {git:?}, default-features = false")),
            None => keys.push(format!(
                "version = {:?}",
                self.version.as_deref().unwrap_or("*")
            )),
        }
        if !self.features.is_empty() {
            keys.push(format!("features = {:?}", self.features));
        }
        format!("{} = {{ {} }}", self.name, keys.join(", "))
    }
}

impl Printer<'_> {
    /// What the printed source depends on, sorted by name.
    pub fn dependencies(&mut self) -> Result<Vec<Dependency>> {
        let bundle = self.bundle;
        let known = |name: &str| {
            bundle
                .ext_crates
                .iter()
                .find(|krate| krate.crate_id.replace('-', "_") == name)
        };
        let api_features = if self.needs.enumset {
            vec!["enumset"]
        } else {
            vec![]
        };
        let mut found = vec![Dependency::new("ww_api", known("ww_api"), api_features)];
        if self.needs.ww_si {
            let mut features = vec!["quantities"];
            features.extend(&self.needs.ww_si_features);
            found.push(Dependency::new("ww_si", known("ww_si"), features));
        }
        if self.needs.ww_keyed {
            found.push(Dependency::new("ww_keyed", known("ww_keyed"), vec![]));
        }
        for idx in self.needs.crates.clone() {
            let krate = bundle.crate_version(idx)?;
            check_crate_name(&krate.crate_id)?;
            if found
                .iter()
                .any(|dep| dep.name == krate.crate_id.replace('-', "_"))
            {
                continue;
            }
            let dep = Dependency::new(&krate.crate_id, Some(krate), vec![]);
            match dep.git {
                None => self.note(format!(
                    "{} {} is a crate of the device's own project: say in Cargo.toml where it comes from",
                    dep.name,
                    version(krate)
                )),
                Some(WW_STDLIB) => self.note(format!(
                    "{} is taken from ww_stdlib by its name: correct Cargo.toml if it is your own",
                    dep.name
                )),
                Some(_) => {}
            }
            found.push(dep);
        }
        found.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(found)
    }
}

/// The manifest of the crate `krate` with `dependencies`; `is_set_enum`: some enum is derived by `enumset`.
pub(super) fn manifest(
    bundle: &ApiBundleOwned,
    krate: &FullVersionOwned,
    dependencies: &[Dependency],
    is_set_enum: bool,
) -> Result<String> {
    check_crate_name(&krate.crate_id)?;
    let own = version(krate);
    if own
        .chars()
        .any(|c| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '-'))
    {
        bail!("{own:?} is not a version");
    }
    let mut out = format!(
        "[package]\nname = {:?}\nversion = {own:?}\nedition = \"2024\"\npublish = false\n\
         description = \"The API of a device, printed by `ww api trait`\"\n",
        krate.crate_id
    );
    if let Some(wire) = bundle.wire {
        write!(
            out,
            "\n# The wire version: clients talk to a device on the same line, `#[since]` names its revisions\n\
             [package.metadata.wire_weaver]\nwire = \"{wire}\"\n"
        )?;
    }
    let std: Vec<_> = dependencies
        .iter()
        .filter(|dep| dep.git.is_some())
        .map(|dep| format!("{:?}", format!("{}/std", dep.name)))
        .collect();
    write!(
        out,
        "\n[features]\ndefault = [\"std\"]\n# build against std instead of no_std\nstd = [{}]\n\n[dependencies]\n",
        std.join(", ")
    )?;
    if is_set_enum {
        out.push_str("enumset = { version = \"1.1\", default-features = false }\n");
    }
    for dep in dependencies {
        if let (Some(_), Some(version)) = (dep.git, &dep.version) {
            writeln!(out, "# the device was built with {version}")?;
        }
        writeln!(out, "{}", dep.line())?;
    }
    Ok(out)
}

fn check_crate_name(name: &str) -> Result<()> {
    names::crate_ident(name)?;
    if !name.is_ascii() {
        bail!("{name:?} is not the name of a crate");
    }
    Ok(())
}
