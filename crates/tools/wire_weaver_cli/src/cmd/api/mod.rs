mod ast;
pub mod check;
pub mod diff;
pub use line::LineCommand;
mod line;
mod save;
pub mod scaffold;
mod snapshots;
pub mod trait_print;

use anyhow::Result;
use wire_weaver_core::ServerScaffoldConfig;

use crate::registry::{BoxFuture, CommandDef, Connection, DeviceUse, GlobalFlags, Ran, Run};
use clap::{FromArgMatches, Subcommand, ValueHint};
use std::path::PathBuf;
use tracing::level_filters::LevelFilter;

// parsed once from the command line, its size doesn't matter
#[allow(
    clippy::large_enum_variant,
    reason = "boxing the large variant would add an allocation for no gain here"
)]
#[derive(Subcommand)]
pub enum ApiCommand {
    /// Print API tree
    Tree {
        /// Path to crate which defines ww_trait
        #[arg(value_hint = ValueHint::DirPath)]
        path: PathBuf,

        /// Optional trait name if more than one is present
        #[arg(long)]
        name: Option<String>,

        /// Do not print documentation for each resource
        #[arg(short('d'), long)]
        skip_docs: bool,

        /// Also print all types the API refers to
        #[arg(short('t'), long)]
        types: bool,
    },
    /// Print the API crate of a device: its trait, types, units and docs as Rust source
    ///
    /// Connects to a device like every device command, or reads a saved bundle. Works for every device with
    /// introspection, also for one that builds its API at start. What the device doesn't tell, such as the value of a
    /// field's default, is a note on stderr; what a trait can't say is an error that names it.
    ///
    /// Examples:
    ///
    ///   ww api trait                      print the trait of the connected device
    ///
    ///   ww api trait --out oven_api       write a crate, for `ww api scaffold oven_api`
    ///
    ///   ww api trait api_snapshots/oven_api_0_1_0.ron
    Trait {
        /// A saved bundle instead of a device: a snapshot (`.ron`) or a cached bundle (`.ww`)
        #[arg(value_hint = ValueHint::FilePath)]
        bundle: Option<PathBuf>,

        /// Write a crate with its Cargo.toml into this directory. Files that exist are not overwritten
        #[arg(long, value_name = "DIR", value_hint = ValueHint::DirPath)]
        out: Option<PathBuf>,
    },
    /// Generate server side scaffold: a server struct, a stub for every handler and a `ww_codegen!` invocation
    ///
    /// Every method, property getter and setter stub returns Unimplemented, stream and on-changed handlers do
    /// nothing and no array index is valid, so the generated code compiles and answers every method and property
    /// request right away.
    /// Handler signatures depend on the options below, pass the same ones `ww_codegen!` is going to use.
    Scaffold {
        /// Path to crate which defines ww_trait
        #[arg(value_hint = ValueHint::DirPath)]
        path: PathBuf,

        /// The API root to scaffold: a trait name, or `module::Trait` in a crate with several roots
        /// (`wire_v2::Thermo`, EVO-37). Required when the crate defines more than one
        #[arg(long, alias = "name")]
        root: Option<String>,

        /// Server struct name
        #[arg(long, default_value = "Server")]
        server: String,

        /// Generate handlers for `no_alloc = false`, taking owned arguments (e.g. String instead of &str)
        #[arg(long)]
        alloc: bool,

        /// Generate async handlers
        #[arg(long)]
        use_async: bool,

        /// Which handlers are `async fn` and which plain `fn` with --use-async, e.g.
        /// "device.settings.*|meter.reading=async, _=sync"; empty: all follow --use-async (see ww_codegen! docs)
        #[arg(long, default_value = "")]
        handler_model: String,

        /// Which items run side by side through `&self` handlers, e.g. "sensors.*|status=shared"; their method
        /// handlers, getters and the valid indices on their path take `&self`; empty: every item is exclusive (see
        /// ww_codegen! docs)
        #[arg(long, default_value = "")]
        receiver_model: String,

        /// Method model, see ww_codegen! docs
        #[arg(long, default_value = "_=immediate")]
        method_model: String,

        /// Property model, see ww_codegen! docs
        #[arg(long, default_value = "_=get_set")]
        property_model: String,

        /// Const model, see ww_codegen! docs: `BOARD|IDS=fn` for `const` items whose value is fixed at boot or
        /// link time instead of a Rust const
        #[arg(long, default_value = "")]
        const_model: String,

        /// Medium type passed to handlers in `Context` (e.g. `crate::Medium`), see ww_codegen! docs
        #[arg(long)]
        medium: Option<String>,

        /// `#[optional]` items or groups to leave out (`i2c.pullups`, `reset`): no stubs, `omit = [..]` in
        /// ww_codegen!. Repeat or separate with commas
        #[arg(long, value_delimiter = ',', value_name = "TRAIT_ITEM.ITEM")]
        omit: Vec<String>,

        /// `+observe` properties, or traits with them, this firmware doesn't observe (`status`, `bus.errors`, `bus`):
        /// `not_observed = [..]` in ww_codegen!, no state for them; observing them is refused with `NotObservable`.
        /// Repeat or separate with commas
        #[arg(long, value_delimiter = ',', value_name = "TRAIT_ITEM.PROPERTY")]
        not_observed: Vec<String>,

        /// Levels with `+batched` properties to sample through observe cells (API-50), by their `ObserveState`
        /// field (`root_foc`): a static `<Level>Cells` per level and `observe_cells = ".."` in ww_codegen!.
        /// Repeat or separate with commas
        #[arg(long, value_delimiter = ',', value_name = "LEVEL")]
        observe_cells: Vec<String>,

        /// This firmware takes no samples of its `+batched` properties (SRV-56): `observe_samples = false` in
        /// ww_codegen!, no batcher, outbox or `Series` encoder; `Samples` mode is refused with `ModeNotSupported`
        #[arg(long)]
        no_observe_samples: bool,

        /// No level of this firmware can be armed (SRV-122): `holds = false` in ww_codegen!, no table of armed levels. What
        /// acts at a level with `hold = required` is then refused, one with `hold = optional` costs nothing
        #[arg(long)]
        no_holds: bool,

        /// This firmware has a lock (CBUS-26): `lock = true` in ww_codegen!. While it is locked, what leaves a lasting
        /// change is refused until a person at the device opens the lock
        #[arg(long)]
        lock: bool,

        /// Introspection mode for ww_codegen!: `no_docs` or `with_docs`; absent: disabled
        #[arg(long, value_parser = ["no_docs", "with_docs", "disabled"])]
        introspect: Option<String>,

        /// Keep the introspection data compressed in flash (INT-16): `lz4`; absent: none
        #[arg(long, value_parser = ["lz4", "none"], requires = "introspect")]
        introspect_compression: Option<String>,

        /// Write to a file instead of stdout, refuses to overwrite an existing one
        #[arg(short, long, value_hint = ValueHint::FilePath)]
        output: Option<PathBuf>,

        /// Refuse a `#[no_unit_hint]` with no reason or an empty one (TOOL-22)
        #[arg(long)]
        strict: bool,
    },
    /// Save all traits and types defined in a crate into `<path>/api_snapshots/<crate>_<major>_<minor>_<patch>.ron`
    ///
    /// A crate with several API roots (`[package.metadata.wire_weaver.roots]`) gets one snapshot per root and wire
    /// version instead, `<crate>_<major>_<minor>_<patch>.<module path>.<Trait>@w<line>.<revision>.ron`: the root and
    /// what it reaches, checked against the root's previous snapshot. A root that didn't change since keeps that one.
    ///
    /// Snapshots are meant to be committed and kept unchanged, so that API bundles (e.g., device introspection data)
    /// can refer to these traits and types by crate name and version only, instead of carrying their definitions.
    /// Traits and types from other crates are only referenced, save a snapshot of each of those crates as well.
    ///
    /// Only the snapshot of the crate's current version is written: saved, or refreshed when the source changed since
    /// (a no-op if nothing changed). A released version's snapshot never changes: bump the crate version instead
    /// (compatible position for doc-only changes). The version is compared with the previous version's snapshot as
    /// `ww api check` does, and is only saved if bumped enough.
    Save {
        /// Path to crate which defines ww_trait's and/or data types
        #[arg(value_hint = ValueHint::DirPath)]
        path: PathBuf,

        /// Save even if traits or types changed without a sufficient version bump
        #[arg(long)]
        force: bool,

        /// Save the snapshot of this dependency of the crate at `path`, from the source Cargo builds it from (a git
        /// or registry dependency too): for a crate kept in another repository
        #[arg(long, value_name = "CRATE", requires = "snapshots_dir")]
        dep: Option<String>,

        /// Save into this directory instead of the crate's `api_snapshots/`
        #[arg(long, value_hint = ValueHint::DirPath)]
        snapshots_dir: Option<PathBuf>,
    },
    /// Check that the crate version is bumped enough for the changes made since the latest saved snapshot
    ///
    /// Traits and types defined in the crate are compared with the newest snapshot in `<path>/api_snapshots/` that is
    /// not newer than the crate version (see docs/evolution/versions.md). Breaking changes require a bump of the
    /// breaking position (minor before 1.0, major after), any other change, doc comments included, a bump of the
    /// compatible position (patch before 1.0, minor after).
    Check {
        /// Path to crate which defines ww_trait's and/or data types, or to a snapshot, which is then compared with
        /// the previous snapshot in the same directory
        #[arg(value_hint = ValueHint::AnyPath)]
        path: PathBuf,

        /// Compare with this snapshot instead of the latest one saved in the crate
        #[arg(long, value_hint = ValueHint::FilePath)]
        against: Option<PathBuf>,

        /// Fail if there is no snapshot to compare with, instead of passing unchecked
        #[arg(long)]
        strict: bool,

        /// Require the snapshot of the crate's current version and the source to match it, and check the bump from
        /// the previous version's snapshot to it (implies --strict)
        #[arg(long)]
        require_current: bool,
    },
    /// List every change made since the latest saved snapshot, doc comments included
    ///
    /// Compares the same versions as `ww api check`, and prints each added, removed or changed trait, resource,
    /// type, field, variant, doc comment and dependency version, followed by the verdict of `ww api check`. Unlike
    /// it, doesn't fail if the version is not bumped enough.
    Diff {
        /// Path to crate which defines ww_trait's and/or data types, or to a snapshot, which is then compared with
        /// the previous snapshot in the same directory
        #[arg(value_hint = ValueHint::AnyPath)]
        path: PathBuf,

        /// Compare with this snapshot instead of the latest one saved in the crate
        #[arg(long, value_hint = ValueHint::FilePath)]
        against: Option<PathBuf>,
    },
    /// Keep the definitions an earlier snapshot of a crate version had and its current snapshot no longer has
    ///
    /// A refresh in place keeps them by itself (EVO-68); this is for one that happened before, with the old snapshot
    /// taken from git history: frozen snapshots and devices that name those definitions by signature are understood
    /// again, and the checker compares the two definitions (EVO-69). A definition kept already gets the record of its
    /// catch-alls and markers when it has none (EVO-111).
    KeepSuperseded {
        /// The earlier snapshot (`git show REV:path/to/crate_0_1_0.ron > old.ron`)
        #[arg(value_hint = ValueHint::FilePath)]
        old: PathBuf,

        /// The current snapshot of the same crate version
        #[arg(long, value_hint = ValueHint::FilePath)]
        current: PathBuf,

        /// The directory to keep them in, the crate's `api_snapshots/superseded/`
        #[arg(long, value_hint = ValueHint::DirPath)]
        into: PathBuf,
    },
    /// Copy the API snapshots of every crate under the given paths into this user's cache
    ///
    /// Each crate's `api_snapshots/*.ron` and `api_snapshots/superseded/*.ww` are checked and copied into
    /// `~/.wire_weaver/snapshots/`, so a device built with those crates is understood without their sources at hand
    /// (a checkout of ww_stdlib, a product's API crates). A path may also be an `api_snapshots/` directory itself.
    Cache {
        /// Directories to look for crates under: a checkout, a workspace, one crate
        #[arg(required = true, value_hint = ValueHint::DirPath)]
        paths: Vec<PathBuf>,
    },
    /// Fetch the API snapshot of a crate version into this user's cache
    ///
    /// Looks through what this host has first (snapshots embedded in ww, the cache, Cargo's sources on this machine),
    /// then crates.io and the GitHub repository `~/.wire_weaver/sources.toml` names for the crate. A miss remembered
    /// from an earlier fetch is forgotten first. WW_OFFLINE=1, or `offline = true` in sources.toml, turns the fetch
    /// off.
    Fetch {
        /// The crate: `ww_adc`
        #[arg(value_name = "CRATE")]
        crate_name: String,

        /// Its version: `0.3.0`
        #[arg(value_name = "VERSION")]
        crate_version: String,
    },
    /// Refresh the pinned references of a frozen snapshot to what the source gives (EVO-70)
    ///
    /// Rewrites only the signatures by which the snapshot of the crate's current version names other crates'
    /// traits and types, and those crates' versions, keeping every other byte (an old-format snapshot stays in its
    /// format). For a fixture that follows the live stdlib by path; refused when the source no longer works with
    /// the snapshot on the wire, unless --accept-breaking.
    RefreshPins {
        /// Path to the crate
        #[arg(value_hint = ValueHint::DirPath)]
        path: PathBuf,

        /// The snapshot to refresh, instead of the one of the crate's current version
        #[arg(long, value_hint = ValueHint::FilePath)]
        snapshot: Option<PathBuf>,

        /// Refresh them across a wire break too: a stated break of a dependency
        #[arg(long)]
        accept_breaking: bool,

        /// Print what would change, write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Start or end a wire line of a crate with several API roots (TOOL-33, EVO-37)
    #[command(subcommand)]
    Line(LineCommand),
    /// Print AST
    Ast {
        /// Path to crate which defines ww_trait
        #[arg(value_hint = ValueHint::DirPath)]
        path: PathBuf,

        /// Optional trait name if more than one is present
        #[arg(long)]
        name: Option<String>,
    },
}
pub(crate) fn api(cmd: ApiCommand) -> Result<()> {
    match cmd {
        ApiCommand::Tree {
            path,
            name,
            skip_docs,
            types,
        } => {
            let mut bundle = wire_weaver_core::load(&path, name, false)?;
            // as `ww introspect` sees it: generic instances concrete, so a `Fixed` shows its unit (CLT-54)
            wire_weaver_client::ww_self::generics::prepare(&mut bundle)?;
            print!("{}", crate::api_tree::render(&bundle, skip_docs));
            if types {
                println!();
                print!("{}", crate::api_tree::render_types(&bundle, skip_docs));
            }
            Ok(())
        }
        ApiCommand::Scaffold {
            path,
            root,
            server,
            alloc,
            use_async,
            handler_model,
            receiver_model,
            method_model,
            property_model,
            const_model,
            medium,
            omit,
            not_observed,
            observe_cells,
            no_observe_samples,
            no_holds,
            lock,
            introspect,
            introspect_compression,
            output,
            strict,
        } => scaffold::scaffold(
            path,
            root,
            ServerScaffoldConfig {
                server_struct: server,
                no_alloc: !alloc,
                use_async,
                handler_model,
                receiver_model,
                method_model,
                property_model,
                const_model,
                medium,
                omit,
                not_observed,
                observe_cells,
                observe_samples: !no_observe_samples,
                holds: !no_holds,
                lock,
                introspect: introspect.unwrap_or_default(),
                introspect_compression: introspect_compression.unwrap_or_default(),
            },
            output,
            strict,
        ),
        // answered by `run`, which has the device
        ApiCommand::Trait { bundle, out } => {
            trait_print::trait_command(bundle.as_deref(), out.as_deref(), None)
        }
        ApiCommand::Save {
            path,
            force,
            dep,
            snapshots_dir,
        } => save::save(path, force, dep, snapshots_dir),
        ApiCommand::Check {
            path,
            against,
            strict,
            require_current,
        } => check::check(
            path,
            check::CheckOptions {
                against,
                strict,
                require_current,
            },
        ),
        ApiCommand::Diff { path, against } => diff::diff(path, against),
        ApiCommand::KeepSuperseded { old, current, into } => {
            save::keep_superseded(old, current, into)
        }
        ApiCommand::Cache { paths } => snapshots::cache(paths),
        ApiCommand::Fetch {
            crate_name,
            crate_version,
        } => snapshots::fetch(crate_name, crate_version),
        ApiCommand::RefreshPins {
            path,
            snapshot,
            accept_breaking,
            dry_run,
        } => save::refresh_pins(path, snapshot, accept_breaking, dry_run),
        ApiCommand::Line(cmd) => line::line(cmd),
        ApiCommand::Ast { path, name } => ast::print_ast(path, name),
    }
}

/// `ww api`.
fn command() -> clap::Command {
    ApiCommand::augment_subcommands(clap::Command::new("api"))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .about("Work on the source of an API crate: tree, trait, scaffold, snapshots, checks")
}

fn run(run: Run<'_>) -> BoxFuture<'_, Result<Ran>> {
    Box::pin(async move {
        let cmd = ApiCommand::from_arg_matches(&run.matches)?;
        match cmd {
            ApiCommand::Trait { bundle: None, out } => {
                trait_print::trait_command(None, out.as_deref(), Some(run.device()))?;
            }
            cmd => api(cmd)?,
        }
        Ok(Ran::DONE)
    })
}

/// Whether the command line is `ww api trait` without a saved bundle, the one that needs a device.
fn is_trait_of_device(matches: &clap::ArgMatches) -> bool {
    matches
        .subcommand_matches("trait")
        .is_some_and(|matches| matches.get_one::<PathBuf>("bundle").is_none())
}

inventory::submit! {
    CommandDef::new("api", 30, command, run)
        .globals(&[("", GlobalFlags::Neither), ("trait", GlobalFlags::Device)])
        .connection(|matches| {
            Ok(if is_trait_of_device(matches) {
                Connection::Device(DeviceUse::FULL)
            } else {
                Connection::None
            })
        })
        .log_level(|matches| {
            if is_trait_of_device(matches) {
                LevelFilter::WARN
            } else {
                LevelFilter::INFO
            }
        })
}
