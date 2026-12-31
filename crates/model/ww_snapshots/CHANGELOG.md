# Changelog

## Unreleased

### Features

- `Resolver::device_bundle_nearby`: a bundle lookup without the `CARGO_HOME` scan and the fetch (INT-22).
- A registry crate is found without reading any git checkout; the full scan says what it looks for (INT-22).
- `Resolver::search_device_bundle_in_background`: looks once per hash and caches what it finds (INT-22).
- Reads snapshots of model format 0.18.0, which have no `BusApi::schedule` (CBUS-23).
- Reads snapshots of model format 0.17.0, which have no `Meta::lifecycle` and `Meta::safe` (API-85).
- Superseded definitions are cached, fetched, embedded and loaded with the catch-alls and markers recorded beside them (EVO-111).
- Reads snapshots of model format 0.16.0, which have no `BusApi::liveliness` (CBUS-10).
- `Resolver::with_path_crates` and `cargo::path_crates`: lookups of path crates never scan `CARGO_HOME` (EVO-109).
- `Resolver::by_signature` remembers found definitions and keeps them in the definition cache; misses last one `inline_skipped` run (EVO-108).
- A lookup through every source parses each distinct snapshot file once (EVO-108).
- Feature `test-support`: `Resolver::with_gate` holds lookups at a `gate::Gate`, naming the threads that came (SRV-106).

### Fixes

- `Resolver` lists a `superseded/` directory once until it changes: checking a crate with hundreds of definitions is several times faster (EVO-108).
- `Resolver::superseded` looks for a missed definition again, so one saved later is found (EVO-108).

### Breaking

- `Snapshot` has no `text` field and a new `saved_hash`: the cache keeps snapshots in binary form (EVO-105).

- `Set::new` takes a third slice, the set's device bundles; pass `&[]` for none (INT-22).
- In a build script `CargoSources` reads no `Cargo.lock` and fails with `rustc::LeavesBuildScript`, naming `snapshot_set!` (`rustc::BuildScript`, field `build_script`); `build::workspace_set`, `build::write_set` and `build::Written` are gone, a binary embeds its set with `ww_api::snapshot_set!()`. `RustcBuild::from_script_env` and `script_out_dir` are gone (API-14).
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- `file::parse` refuses a snapshot of another model format than `ww_self::VERSION` before reading it, naming the re-save step (EVO-82); new `file::check_format`. Test `model_format_frozen` fails when the model changes without a new format.

### Fixes

- `find_cargo_dirs` skips the unlocked `CARGO_HOME` scan once the workspace lock already found the crate (TEST-44).

- `cache::store_file` compares lengths first and no longer reads a cached file of another length whole.

- A miss in Cargo's git checkouts reads their packages from `snapshots/cargo_checkouts.txt`: 13 ms instead of 0.6-4 s (EVO-80).
- The `fetch` feature names `ring` as its TLS provider: a newer `ureq` no longer brings `aws-lc-sys`, C built with cmake (EVO-80).
- A lookup adds snapshots the cache lacks and replaces none: one by signature put another checkout's revision there (EVO-80).
- Outside a build, `CargoSources` resolves a crate walked in a dependency's checkout by the lock of the workspace at hand (new field `workspace`, the current directory's by default), not the checkout's own; the evolution checker failed on a fresh `CARGO_HOME` (API-14).
- `Resolver::read_error` names a version whose file existed but could not be read (an old or damaged model format), so a caller can tell that apart from truly having no snapshot; `Resolver::snapshot` answering `None` either way once let codegen inline a dependency whose snapshot was merely unreadable (EVO-82).
- `CargoSources` finds a git dependency in the checkout of the URL its lock names; a repository fetched by https and ssh broke the walk (API-14).
- `CargoSources::locked_package_dir` looks up only the named package, not every crate the lock lists (1.8 s to 0.08 s).
- In a proc macro of a crate built as a dependency, `CargoSources` uses the building workspace's `Cargo.lock`, checked against Cargo's dep-info, not the crate's own (API-14).
- A crate from a git checkout builds again when the build directory keeps dep-info of an older commit; its sibling path members count as pinned (API-14).
- `CargoSources` reads a `[patch]` as Cargo does: `include`d config files, `CARGO_HOME/config.toml`, the build's `--config`; config wins over the manifest (API-14).
- The crate walker resolves a dependency that two same-named packages share by its git source: a `Cargo.lock` entry names it without its `#rev`.
- `Resolver` finds an earlier version's snapshot in the `api_snapshots/` of the crate at the version the lock pins (`CargoSources::locate_crate`); the checker no longer needs it in `~/.wire_weaver` (EVO-80).
- `Resolver` scans `CARGO_HOME`'s git checkouts once, not on every lookup (`cargo::Fetched`); the checker's tests ran 10x faster (EVO-80).
- `CargoSources` finds a `[patch]` in `.cargo/config.toml` of any directory above the workspace, as Cargo reads it; a sibling checkout patched from a parent folder had "no source".

### Features

- Reads snapshots of model format 0.14.0, which have no `ApiBundle::bus` (CBUS-1).
- Reads snapshots of model format 0.15.0 and older next to the current 0.16.0 (API-66).
- The cache keeps snapshots as binary `.sws` files, read without a RON parse; `file::parse_binary`, `render_binary` (EVO-105).

- `Resolver::inline_runs` counts the put-backs of skipped definitions, so a host can tell the work it skipped (CLT-99).
- Reads snapshots of model formats 0.11.0 to 0.13.0, which have no short name (API-81).
- Reads snapshots of model formats 0.12.0 and older beside 0.13.0, which has `EnumSet` (INT-27).
- Reads snapshots of model formats 0.11.0 and older beside 0.12.0, which has `char` (INT-26).
- Reads snapshots of model formats 0.10.0 and older beside 0.11.0 (SRV-98).
- New `index` module (`write`, `refresh`, `check`) for `api_snapshots/index.toml`; `Resolver::files_read` names the files read (EVO-98).
- Reads snapshots of model formats 0.4.0 to 0.9.0 beside 0.10.0, which keeps moved types (EVO-97).
- `Resolver::device_bundle` finds a device's bundle by API hash in sets, directories, the cache, Cargo's sources and fetched archives (INT-22).
- New `bundles` module: `api_snapshots/bundles/<crate>_<x>_<y>_<z>.<hash>.swb` files, checked against their hash on every read (INT-22).
- `file::parse` reads model format 0.8.0 beside 0.9.0, which only adds `TrackLayout::State` (API-74).
- `build::set_files` and `build::locked_crate_dirs`: the files of a `Set`, read and checked, for `snapshot_set!` (EVO-90).
- `CargoSources::lock_file`: the `Cargo.lock` to use, known already, for walks of a compiled crate's dependencies in a proc macro (EVO-89).
- `file::parse` reads model formats 0.4.0 to 0.7.0, checking each file's hash in its own format (EVO-87).
- `file::root_file_name`, `file::root_of_file_name` and `file::RootFileName`: per-root snapshot file names (EVO-38), moved from `wire_weaver_evolution`.
- Snapshots of model format 0.6.0 stay readable beside 0.7.0, which adds mount slots (SRV-76).
- Reads snapshots of model formats 0.4.0 and 0.5.0, from before `Meta::track` (API-71).
- Reads snapshots of model format 0.4.0, from before `Meta::effects` (API-58), hash still checked; new `file::fields_missing_from`.
- `file::parse` reads snapshot files of model format 0.4.0 (API-58); a file whose re-encoded bytes miss its hash is refused with the re-save step.
- `cargo::git_checkout_dir_name`: the `git/checkouts/` directory Cargo makes for a git URL.
- `rustc::RustcBuild`: the build a proc macro runs in, from rustc's arguments; `CargoSources::rustc` sets it (API-14).
- `RustcBuild::cargo_cwd` and `cargo_configs`: where the build's Cargo runs and its `--config` arguments.
- `CargoSources::locked_package_dir`: the directory of one package the lock pins, such as a git dependency's checkout.
- `cache::default_root` honors `WIRE_WEAVER_HOME` (EVO-80), so the cache, `sources.toml` and definitions move with it.
- `Resolver::offline(workspace)` (EVO-80): the embedded sets and the sources a workspace's `Cargo.lock` pins, no cache, no fetch; `Resolver::cache_root()`; `CargoScan::unlocked`, whether a crate the lock doesn't list is looked for in all of `CARGO_HOME` (hosts: yes). `CargoScan` literals need the field.
- `Resolver` (EVO-80): the chain in the order sources are added, `global()` for hosts (with `fetch`), `local()` for the checker; `cargo::locate_version`; `fetch` from crates.io or GitHub, bounded and checked, misses remembered.
- `build::workspace_set` (EVO-80): a build script writes the `Set` of every crate in its lock that has `api_snapshots/`; `cargo::CargoSources::locked_package_dirs`.
- New crate (EVO-80): snapshots resolved by crate name and version through embedded `Set`s, the cache `~/.wire_weaver/snapshots/`, Cargo's sources and a fetch; every file checked against its SHA-256 header and its crate version; `file`, `dir`, `cache`, `limits`, `Set`.
