//! The command: a device or a saved bundle in, a crate on stdout or in a directory out.

use std::{fs, io::Write as _, path::Path};

use anyhow::{Context, Result, anyhow, bail};
use shrink_wrap::DeserializeShrinkWrapOwned;
use wire_weaver_client::{
    DynClient,
    evolution::snapshot_files,
    snapshots::{Resolver, bundles},
    ww_self::{ApiBundleOwned, compressed},
};

use super::PrintedCrate;

/// `ww api trait [BUNDLE] [--out DIR]`: `device` is the connected one, `None` with a saved bundle.
pub(in crate::cmd::api) fn trait_command(
    bundle: Option<&Path>,
    out: Option<&Path>,
    device: Option<&DynClient>,
) -> Result<()> {
    let mut bundle = match (bundle, device) {
        (Some(path), _) => saved(path)?,
        (None, Some(device)) => {
            let introspect = device
                .device_introspect()
                .ok_or_else(|| anyhow!("device did not provide introspection data"))?;
            introspect.sent_api_bundle.as_ref().clone()
        }
        (None, None) => bail!("no device and no saved bundle"),
    };
    // what stays skipped matters only where the trait names it, and is an error there
    Resolver::global().inline_skipped(&mut bundle);
    let printed = super::print(&bundle)?;
    match out {
        Some(dir) => {
            write_crate(dir, &printed)?;
            eprintln!("{} written to {}", printed.name, dir.display());
        }
        None => std::io::stdout().write_all(printed.lib_rs.as_bytes())?,
    }
    for note in &printed.notes {
        eprintln!("note: {note}");
    }
    Ok(())
}

/// The model in the file at `path`: a snapshot (`.ron`), or a bundle as the client keeps the ones it met (`.ww`).
fn saved(path: &Path) -> Result<ApiBundleOwned> {
    if path.extension().is_some_and(|extension| extension == "ron") {
        return snapshot_files::parse(path).map_err(|e| anyhow!(e));
    }
    let bytes =
        bundles::read(path)?.with_context(|| format!("{}: no such file", path.display()))?;
    let at = || path.display().to_string();
    let bytes = compressed::bundle_bytes(&bytes)
        .map_err(|e| anyhow!("{e:?}"))
        .with_context(at)?;
    ApiBundleOwned::from_ww_bytes_owned(&bytes)
        .map_err(|e| anyhow!("{e:?}"))
        .with_context(at)
}

/// Writes the crate into `dir`. Files that exist are never touched: neither is written when one is there.
fn write_crate(dir: &Path, printed: &PrintedCrate) -> Result<()> {
    let files = [
        (dir.join("Cargo.toml"), &printed.manifest),
        (dir.join("src/lib.rs"), &printed.lib_rs),
    ];
    for (path, _) in &files {
        if path
            .try_exists()
            .with_context(|| path.display().to_string())?
        {
            bail!("{} exists: name a new directory with --out", path.display());
        }
    }
    let src = dir.join("src");
    fs::create_dir_all(&src).with_context(|| format!("creating {}", src.display()))?;
    for (path, text) in files {
        let mut file =
            fs::File::create_new(&path).with_context(|| format!("creating {}", path.display()))?;
        file.write_all(text.as_bytes())
            .with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn printed(name: &str) -> PrintedCrate {
        PrintedCrate {
            name: name.to_owned(),
            manifest: "[package]\n".to_owned(),
            lib_rs: "//! An API\n".to_owned(),
            dependencies: vec![],
            notes: vec![],
        }
    }

    #[test]
    fn a_crate_never_overwrites_a_file() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/ww_trait_print")
            .join(format!("overwrite-{}", std::process::id()));
        write_crate(&dir, &printed("oven")).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
            "//! An API\n"
        );
        fs::remove_file(dir.join("Cargo.toml")).unwrap();
        let error = write_crate(&dir, &printed("oven")).unwrap_err().to_string();
        assert!(error.contains("lib.rs exists"), "{error}");
        assert!(
            !dir.join("Cargo.toml").exists(),
            "the other file is not written either"
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
