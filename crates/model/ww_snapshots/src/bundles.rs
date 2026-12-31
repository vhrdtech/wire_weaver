//! Device API bundles kept by their API hash, so a host finds the introspection data of a device that does not send
//! it (`introspect = "disabled"`, INT-22).
//!
//! A bundle file holds the encoded bundle exactly as the device's build hashed it (uncompressed, its own model
//! format), named `<crate>_<x>_<y>_<z>.<hash>.swb` after the bundle's root crate and its API hash in hex: the first
//! 8 bytes of SHA-256 over the bytes ([ww_self::signature::api_hash]). A crate keeps them in `api_snapshots/bundles/`,
//! the cache in `~/.wire_weaver/snapshots/bundles/`; [crate::Set]s embed them and the fetch carries them like
//! `superseded/`.
//!
//! The name's hash is checked against the bytes on every read, so a file renamed or changed is refused, and a host
//! asks only for the hashes the device sent: no source can hand it another API. Files are bounded by
//! [BUNDLE_FILE_BYTES_MAX] before they are read. Decoding is the caller's, with the checks every piece of
//! introspection data gets.

use crate::file;
use crate::limits::{BUNDLE_FILE_BYTES_MAX, BUNDLE_FILES_MAX};
use anyhow::{Context, Result, bail};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::Path;
use ww_self::signature::{SIGNATURE_LEN, api_hash};
use ww_version::FullVersionOwned;

/// The directory inside an `api_snapshots/` that keeps bundle files.
pub const BUNDLES_DIR: &str = "bundles";

/// Extension of a bundle file: shrink_wrap bytes.
pub const EXTENSION: &str = "swb";

/// An API hash as it names a bundle: [SIGNATURE_LEN] bytes.
pub type Hash = [u8; SIGNATURE_LEN];

/// The hash `bytes` are named by.
pub fn hash_of(bytes: &[u8]) -> Hash {
    api_hash(bytes)
}

/// `<crate>_<x>_<y>_<z>.<hash>.swb`.
pub fn file_name(version: &FullVersionOwned, hash: &Hash) -> String {
    format!(
        "{}.{}.{EXTENSION}",
        version.filename_friendly(),
        hex::encode(hash)
    )
}

/// The suffix every bundle file of `hash` ends with, whatever its crate: `.<hash>.swb`.
pub fn hash_suffix(hash: &Hash) -> String {
    format!(".{}.{EXTENSION}", hex::encode(hash))
}

/// The crate version and hash a bundle file name names, `None` for any other name.
pub fn parse_file_name(name: &str) -> Option<(FullVersionOwned, Hash)> {
    let stem = name.strip_suffix(&format!(".{EXTENSION}"))?;
    let (version, hash) = stem.rsplit_once('.')?;
    let version = file::parse_file_name(&format!("{version}.ron"))?;
    let mut parsed = [0u8; SIGNATURE_LEN];
    hex::decode_to_slice(hash, &mut parsed).ok()?;
    Some((version, parsed))
}

/// Checks bytes against the file name they were found under: the name parses and its hash is the bytes' hash.
/// Answers the hash.
pub fn check(name: &str, bytes: &[u8]) -> Result<Hash> {
    let Some((_, named)) = parse_file_name(name) else {
        bail!("`{name}` is not a bundle file name (`<crate>_<x>_<y>_<z>.<hash>.{EXTENSION}`)");
    };
    if bytes.len() as u64 > BUNDLE_FILE_BYTES_MAX {
        bail!(
            "{name}: {} bytes, more than a bundle can be ({BUNDLE_FILE_BYTES_MAX})",
            bytes.len()
        );
    }
    let hash = hash_of(bytes);
    if hash != named {
        bail!(
            "{name}: the bytes hash to {}, not to the hash the name says",
            hex::encode(hash)
        );
    }
    Ok(hash)
}

/// A bundle file found: its name and its bytes, checked against each other.
pub type Found = (String, Vec<u8>);

/// The bytes of the bundle file at `path`, bounded and checked against its name; `Ok(None)` when there is no file.
pub fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| path.display().to_string()),
    };
    let mut bytes = vec![];
    file.take(BUNDLE_FILE_BYTES_MAX + 1)
        .read_to_end(&mut bytes)
        .with_context(|| path.display().to_string())?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .with_context(|| format!("{}: not a file name", path.display()))?;
    check(name, &bytes).with_context(|| path.display().to_string())?;
    Ok(Some(bytes))
}

/// The bundle of `hash` in the directory `dir` (an `api_snapshots/bundles/`): by the file name `version` gives
/// first, then by the hash among every file there, since the version a device reports may name another crate than
/// the bundle's root. `Ok(None)` when there is none; a directory past [BUNDLE_FILES_MAX] entries is refused.
pub fn find(dir: &Path, version: Option<&FullVersionOwned>, hash: &Hash) -> Result<Option<Found>> {
    if let Some(version) = version.filter(|v| file::is_plain_crate_name(&v.crate_id)) {
        let name = file_name(version, hash);
        if let Some(bytes) = read(&dir.join(&name))? {
            return Ok(Some((name, bytes)));
        }
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| dir.display().to_string()),
    };
    let suffix = hash_suffix(hash);
    for (n, entry) in entries.enumerate() {
        if n >= BUNDLE_FILES_MAX {
            bail!(
                "{}: more than {BUNDLE_FILES_MAX} entries, refused",
                dir.display()
            );
        }
        let entry = entry.with_context(|| dir.display().to_string())?;
        let name = entry.file_name();
        if let Some(name) = name.to_str().filter(|name| name.ends_with(&suffix)) {
            return Ok(read(&entry.path())?.map(|bytes| (name.to_owned(), bytes)));
        }
    }
    Ok(None)
}

/// Every bundle file in `dir`, sorted by name; a directory that does not exist has none.
pub fn files(dir: &Path) -> Result<Vec<std::path::PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e).with_context(|| dir.display().to_string()),
    };
    let mut files = vec![];
    for (n, entry) in entries.enumerate() {
        if n >= BUNDLE_FILES_MAX {
            bail!(
                "{}: more than {BUNDLE_FILES_MAX} entries, refused",
                dir.display()
            );
        }
        let path = entry.with_context(|| dir.display().to_string())?.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| parse_file_name(n).is_some())
            && path.is_file()
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Writes `bytes`, the bundle of crate version `version`, into `dir` under its file name, whole and renamed into
/// place. Answers the file name, and whether it was written (`false`: already there with the same bytes).
pub fn store(dir: &Path, version: &FullVersionOwned, bytes: &[u8]) -> Result<(String, bool)> {
    if !file::is_plain_crate_name(&version.crate_id) {
        bail!(
            "`{}` is not a crate name, no bundle file written",
            version.crate_id
        );
    }
    if bytes.len() as u64 > BUNDLE_FILE_BYTES_MAX {
        bail!(
            "{} bytes, more than a bundle can be ({BUNDLE_FILE_BYTES_MAX})",
            bytes.len()
        );
    }
    let name = file_name(version, &hash_of(bytes));
    let written = crate::cache::store_file(dir, &name, bytes)?;
    Ok((name, written))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ww_version::VersionOwned;

    fn version() -> FullVersionOwned {
        FullVersionOwned::new("blinky_api".into(), VersionOwned::new(0, 1, 2))
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ww_bundles_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn file_names_carry_crate_version_and_hash() {
        let hash = [0x44, 0xf8, 0x76, 0x26, 0x79, 0xcf, 0x43, 0x80];
        let name = file_name(&version(), &hash);
        assert_eq!(name, "blinky_api_0_1_2.44f8762679cf4380.swb");
        assert_eq!(parse_file_name(&name), Some((version(), hash)));
        assert_eq!(parse_file_name("blinky_api_0_1_2.ron"), None);
        assert_eq!(parse_file_name("blinky_api_0_1_2.44f87626.swb"), None);
        assert_eq!(parse_file_name("../x_0_1_2.44f8762679cf4380.swb"), None);
    }

    #[test]
    fn a_stored_bundle_is_found_by_name_and_by_hash() {
        let dir = scratch("found");
        let bytes = b"not a real bundle, only bytes".to_vec();
        let (name, written) = store(&dir, &version(), &bytes).unwrap();
        assert!(written);
        assert!(!store(&dir, &version(), &bytes).unwrap().1);
        let hash = hash_of(&bytes);
        assert_eq!(name, file_name(&version(), &hash));
        let found = Some((name.clone(), bytes.clone()));
        assert_eq!(find(&dir, Some(&version()), &hash).unwrap(), found);
        let other = FullVersionOwned::new("reported_api".into(), VersionOwned::new(9, 0, 0));
        assert_eq!(find(&dir, Some(&other), &hash).unwrap(), found);
        assert_eq!(find(&dir, None, &[0; SIGNATURE_LEN]).unwrap(), None);
        assert_eq!(files(&dir).unwrap(), vec![dir.join(&name)]);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A lookup with the device's crate version opens the file by name: it never lists the directory, which holds
    /// thousands of files on a busy host (CLT-79). A directory that can't be listed shows it.
    #[cfg(unix)]
    #[test]
    fn a_lookup_by_version_does_not_list_the_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("by_name");
        let bytes = b"bytes found by name".to_vec();
        let (name, _) = store(&dir, &version(), &bytes).unwrap();
        // write and search, no read: the file opens by name, the directory doesn't list
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o300)).unwrap();
        let found = find(&dir, Some(&version()), &hash_of(&bytes));
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found.unwrap(), Some((name, bytes)));
    }

    /// A file whose bytes do not hash to its name is refused, whatever else it holds.
    #[test]
    fn a_file_with_other_bytes_than_its_name_is_refused() {
        let dir = scratch("refused");
        let bytes = b"the bytes that were hashed".to_vec();
        let (name, _) = store(&dir, &version(), &bytes).unwrap();
        fs::write(dir.join(&name), b"other bytes under the same name").unwrap();
        let e = find(&dir, Some(&version()), &hash_of(&bytes)).unwrap_err();
        assert!(
            format!("{e:#}").contains("not to the hash the name says"),
            "{e:#}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
