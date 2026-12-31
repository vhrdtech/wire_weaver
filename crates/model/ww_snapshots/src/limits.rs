//! Bounds on everything the resolver reads from outside: files of the cache and of Cargo's sources, archives from the
//! network, directories it lists. A file or an answer past a bound is refused and named in the log, never read whole.

use std::time::Duration;

/// A whole-crate snapshot file (`<crate>_<x>_<y>_<z>.ron`, or `.sws` in binary form). The largest one today,
/// exact_units', is 604 KB as RON.
pub const SNAPSHOT_FILE_BYTES_MAX: u64 = 32 << 20;

/// A superseded definition (`superseded/<...>.ww`): one canonical bundle, a few KB today.
pub const SUPERSEDED_FILE_BYTES_MAX: u64 = ww_self::definition_cache::ENTRY_BYTES_MAX;

/// Entries looked at in one `superseded/` directory.
pub const SUPERSEDED_FILES_MAX: usize = 4096;

/// A device bundle file (`bundles/<...>.swb`): one device's introspection data, uncompressed. The largest today is
/// a few hundred KB.
pub const BUNDLE_FILE_BYTES_MAX: u64 = 16 << 20;

/// Entries looked at in one `bundles/` directory; the cache's holds a bundle per device build a host met.
pub const BUNDLE_FILES_MAX: usize = 65_536;

/// Files listed in one `api_snapshots/` index ([crate::index]): every snapshot, superseded definition and bundle.
pub const INDEX_FILES_MAX: usize = 131_072;

/// An index file (`api_snapshots/index.toml`): about 100 bytes a file.
pub const INDEX_FILE_BYTES_MAX: u64 = 32 << 20;

/// Directories below `api_snapshots/` an index looks into: `superseded/` and `bundles/` are one level down.
pub const INDEX_DEPTH_MAX: usize = 4;

/// Depth the RON reader follows into a snapshot file.
pub const RON_RECURSION_LIMIT: usize = 256;

/// Directories looked into under `CARGO_HOME` for one lookup without a lock ([crate::cargo::scan_fetched]).
pub const CARGO_DIRS_SCANNED_MAX: usize = 65_536;

/// The index of Cargo's checkouts in the cache (`snapshots/cargo_checkouts.txt`): about 50 bytes a package, 1.3 MB
/// for a host with 400 checkouts.
pub const CARGO_INDEX_BYTES_MAX: u64 = 16 << 20;

/// Directories looked into in one source tree (a git checkout, a workspace) for its packages, nearest first.
pub const CARGO_TREE_DIRS_MAX: usize = 8192;

/// Dep-info (`.d`) files read in the directories of one build ([crate::rustc::RustcBuild::compiled]).
pub const DEP_INFO_FILES_MAX: usize = 65_536;

/// What is read of one dep-info file: its first line names the crate's sources.
pub const DEP_INFO_BYTES_MAX: u64 = 1 << 20;

/// `Cargo.lock`s of Cargo's git checkouts looked into for the one a crate is built with
/// ([crate::cargo::CargoSources]), when no workspace around the build has it.
pub const CHECKOUT_LOCKS_MAX: usize = 4096;

/// A Cargo config file read for its `[patch]` (`.cargo/config.toml`, an `include` of it, a `--config` file).
pub const CARGO_CONFIG_BYTES_MAX: u64 = 1 << 20;

/// Cargo config files read for one `[patch]` lookup, includes counted: bounds an include cycle too.
pub const CARGO_CONFIG_INCLUDES_MAX: usize = 256;

/// A `Cargo.lock` read.
pub const CARGO_LOCK_BYTES_MAX: u64 = 64 << 20;

/// A `.crate` or a repository archive as received, compressed.
pub const ARCHIVE_BYTES_MAX: u64 = 64 << 20;

/// What is read out of the decompressor of an archive, so a small archive can't unpack without end.
pub const ARCHIVE_UNPACKED_BYTES_MAX: u64 = 256 << 20;

/// Entries looked at in one archive.
pub const ARCHIVE_ENTRIES_MAX: usize = 100_000;

/// Snapshot, superseded and bundle files kept in memory out of one archive.
pub const ARCHIVE_FILES_KEPT_MAX: usize = 8192;

/// A `Cargo.toml` read out of an archive, to learn which crate a directory is.
pub const MANIFEST_BYTES_MAX: u64 = 1 << 20;

/// Connecting to a host.
pub const FETCH_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// One fetch, connect to last byte.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Redirects followed: GitHub's archive URL redirects to codeload once.
pub const FETCH_REDIRECTS_MAX: u32 = 3;

/// A fetch that found nothing is remembered in the cache and not tried again before this.
pub const FETCH_RETRY_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Entries read at the top of a repository for the crates beside a package ([crate::build::locked_crate_dirs]).
pub const SIBLING_DIRS_MAX: usize = 1_000;
