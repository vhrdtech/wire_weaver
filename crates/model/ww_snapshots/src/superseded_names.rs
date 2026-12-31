//! The file names of the `superseded/` directories a resolver looked in. Most lookups by signature find nothing, and a
//! crate keeps hundreds of superseded definitions: reading the directory again for each took most of the checker's
//! time. The names are read again once the directory changed, so a definition saved meanwhile is found (EVO-108).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use ww_self::definition_cache::{self, Kind};
use ww_version::FullVersionOwned;

use crate::limits::SUPERSEDED_FILES_MAX;
use crate::locked::Locked as _;

/// A directory changed less than this ago is read every time: a file system's clock is coarse (2 s on FAT), so a
/// second change can leave the modification time as it is.
const SETTLED: Duration = Duration::from_secs(3);

struct Listed {
    modified: SystemTime,
    /// Sorted.
    names: Vec<String>,
}

/// The names of each directory, by its path.
#[derive(Default)]
pub(crate) struct SupersededNames {
    listed: Mutex<HashMap<PathBuf, Listed>>,
}

impl SupersededNames {
    /// Whether `dir` may keep a definition of the `kind` named `name` of `version`. A directory that can't be listed
    /// or is past the limits says yes: reading it reports what is wrong.
    pub(crate) fn may_have(
        &self,
        dir: &Path,
        kind: Kind,
        version: &FullVersionOwned,
        name: &str,
    ) -> bool {
        let modified = match fs::metadata(dir).and_then(|m| m.modified()) {
            Ok(modified) => modified,
            Err(e) => return e.kind() != std::io::ErrorKind::NotFound,
        };
        let file_name = definition_cache::file_name(kind, version, name, &[]);
        let prefix = file_name.strip_suffix(".ww").unwrap_or(&file_name);
        if let Some(listed) = self.listed.locked().get(dir)
            && listed.modified == modified
        {
            return has_prefix(&listed.names, prefix);
        }
        let Some(names) = list(dir) else {
            return true;
        };
        let found = has_prefix(&names, prefix);
        if modified.elapsed().is_ok_and(|age| age > SETTLED) {
            let listed = Listed { modified, names };
            self.listed.locked().insert(dir.to_owned(), listed);
        }
        found
    }
}

/// The names in `dir`, sorted; `None` when it can't be read or has more than [SUPERSEDED_FILES_MAX].
fn list(dir: &Path) -> Option<Vec<String>> {
    let mut names = vec![];
    for entry in fs::read_dir(dir).ok()? {
        if names.len() == SUPERSEDED_FILES_MAX {
            return None;
        }
        names.push(entry.ok()?.file_name().to_string_lossy().into_owned());
    }
    names.sort_unstable();
    Some(names)
}

/// Whether one of the sorted `names` starts with `prefix`.
fn has_prefix(names: &[String], prefix: &str) -> bool {
    let first = names.partition_point(|name| name.as_str() < prefix);
    names
        .get(first)
        .is_some_and(|name| name.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A settled directory is listed once; a file added later changes it, and is seen.
    #[test]
    fn a_settled_directory_is_listed_once_until_it_changes() {
        let dir = std::env::temp_dir().join(format!("ww_superseded_names_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let version = FullVersionOwned::new("dep".into(), ww_version::VersionOwned::new(0, 1, 0));
        let file = |name: &str| {
            dir.join(definition_cache::file_name(
                Kind::Type,
                &version,
                name,
                &[1; 8],
            ))
        };
        fs::write(file("Here"), b"").unwrap();
        let settle = |ago: u64| {
            let at = SystemTime::now() - Duration::from_secs(ago);
            fs::File::open(&dir).unwrap().set_modified(at).unwrap();
        };
        settle(60);
        let names = SupersededNames::default();
        let may_have = |name: &str| names.may_have(&dir, Kind::Type, &version, name);
        assert!(may_have("Here"));
        assert!(!may_have("Later"));
        assert!(!may_have("Her"), "a name is matched whole");
        assert_eq!(names.listed.locked().len(), 1, "kept");

        fs::write(file("Later"), b"").unwrap();
        assert!(may_have("Later"), "the directory changed");
        settle(30);
        assert!(may_have("Later") && may_have("Here"));
        fs::remove_dir_all(&dir).unwrap();
        assert!(!may_have("Here"), "no directory");
    }
}
