//! The proc-macro side of the codegen pipeline: `ww_trait`/`ww_api_root`/`chorus_bus` walk a trait and emit a Rust
//! trait for rustdoc plus its `*_FULL_GID`/`*_COMPACT_GID`/`*_WIRE_VERSION` consts; `ww_codegen!`/`ww_impl!` re-parse
//! the marked trait's source and emit server or client code; `full_version!`/`compact_version!` read a crate's own
//! version at compile time; `own_snapshot!` embeds a crate's own saved snapshot, `source_bundle!` its bundle made from
//! the source with every definition in-line, `type_bundle!` that of one type, `snapshot_set!` the snapshots of every crate in the build's lock.
use proc_macro::TokenStream;
use syn::parse_macro_input;

mod crate_paths;
mod full_enum;
mod own_snapshot;
mod root_arg;
mod snapshot_set;
mod source_bundle;
mod type_bundle;
mod util;
mod version;
mod wire_version;
mod ww_api;
mod ww_impl_args;
mod ww_trait;

/// Generate types definitions, serdes and API client or server side code in place (proc-macro).
///
/// `wire_weaver_core::gen_client` and `gen_server` generate the same code from a bundle. In a build script, the
/// walker reads only the script's own package (`docs/api/traits.md`), so an API taken from another crate goes
/// through this macro, which runs in rustc and reads it at the version the build pins.
///
/// Arguments:
/// * client = absent or "" - do not generate client code at all;
///     * "std_client" - std client starting from the API root, for a struct implementing
///       `wire_weaver_client::WwClient`; the transport (USB, RTT, WebSocket, UDP) is picked at connect time through
///       `ClientConfig`, see `examples/blinky`
///     * "trait_client" - std client for one trait only, independent of where a device implements it
///     * "bus_client" - std client of a `#[chorus_bus]` root (CBUS-4), generating the struct after `for`: one request
///       to every node with a role, to a group or to one node, an answer from each (`docs/api/chorus.md`); needs
///       `wire_weaver_client`'s `can` feature
///     * "requests" - no client: only the description of the API's requests (CLT-117), a module per trait with, for
///       each item, its path and a type per request with the types of its arguments and answer and its longest
///       messages (`ww_client_server::request::RequestInfo`); for firmware that writes requests and reads answers
///       itself, without `std` or an allocator; no `for <struct>`, needs `ww_client_server`
///     * "embedded" - with `use_async = false`: a client for firmware, without `std` or an allocator (CLT-14),
///       generating the struct after `for`: calls, property reads and writes over any packet line, each ending in
///       `.blocking_call()`. Also emits `MESSAGE_LEN` for its buffers and `link_config(token)`; needs `ww_device`'s
///       `client` feature. With `use_async = true` each call is a future (`.call().await`) in a slot of a
///       `ww_device::client::Peer`, a `static`, and `SLOT_LEN` is emitted for it in place of `MESSAGE_LEN`. The
///       async client also has streams, observed properties and sinks, whose memory is a `static` too; the blocking one
///       has none, and neither has keyed arrays and mounts
///     * "embedded_bus" - the client of a `#[chorus_bus]` root for a node of that bus (CLT-130), generating the struct
///       after `for` with the functions of "bus_client", and `REQUEST_LEN` and `ANSWER_LEN` for its
///       `ww_device::chorus::caller::BusCaller`, a `static`; needs `use_async = true` and `ww_device`'s `chorus` and
///       `client` features
/// * slot_len = "auto" or a number - with any `client` but "sub_level", "bus_client" and "embedded_bus": emit `SLOT_LEN`, the bytes
///   of a slot for one request or its answer, without the text of a common error. "auto" computes it, a type without
///   a bound is then a compile error and the author gives the number. `MAX_LEN` is emitted without it too: the longest message with a common error's
///   text, `None` when unbounded.
/// * server = true/false - whether to generate server code or not.
/// * local_trait = "Name" - emit the API as an async Rust trait `Name` (with `NameDyn` for trait objects) that the
///   generated client and plain local types implement (CLT-57, `docs/advanced/in_process.md`). Usually called in the
///   API crate itself as `ww_codegen!(crate :: Api, local_trait = "Name")`: `crate ::` and no `for <struct>`.
/// * impl_local_trait = "api_crate::Name" - with `client = "std_client"`, implement that trait on the client.
/// * promise_client = "NamePromises" - with `local_trait`: a client over any `Arc<dyn NameDyn>` whose functions return
///   `im_promise` promises run on a runtime it holds, for immediate mode UIs (CLT-102); needs wire_weaver's `promise`
///   feature. Reads retry transient errors, commands are sent once; streams are `Follow`s. Calls carry the
///   `CallContext` given to `new`; a nested level is a sub-client from its accessor.
/// * local_trait_send = false - with `local_trait` or `impl_local_trait`: the trait without `Send` (SRV-73), for
///   single-threaded programs whose state is `Rc` / `RefCell`: no `Send` futures, `LocalBoxFuture`s in `NameDyn`,
///   `Rc<dyn NameDyn>`, `LocalItemStream`s. `serve_trait` serves both forms.
/// * serve_trait = "api_crate::Name" - with `server = true`, generate the handler of every item that local trait
///   expresses, each forwarding to the service of `wire_weaver_server::Serves`, and the server's
///   `WireWeaverAsyncApiBackend` / `WireWeaverSharedApiBackend` (SRV-49, `docs/advanced/serve_trait.md`). Sets the
///   handlers' shape: `use_async`, owned arguments, calls and reads shared; leave out `no_alloc`, `handler_model`,
///   `receiver_model`, `method_model` and `property_model`. Items the trait leaves out are handlers written by hand.
/// * no_alloc = true/false - whether to use std types or RefVec for strings, vectors. Lifetime will be added automatically if no_alloc = true.
/// * use_async - whether to generate async-aware code.
/// * handler_model = "device.settings.*|meter.reading=async, _=sync" - which user handlers are `async fn` and which
///   plain `fn` in an async server (SRV-21); without it all follow `use_async`. Each pattern is a regex matched
///   against an item's whole dotted path (`device.settings.vbus_mode`), first match wins, `_` is the default. Sync
///   handlers are called without `.await`; a handler written the other way is a compile error.
/// * receiver_model = "sensors.*|status=shared" - which items run side by side through `&self` handlers (SRV-65);
///   default `exclusive` for every item. Only methods and property reads can be shared; their handlers, getters and
///   the `valid_indices_*` on their path take `&self`. Adds `process_shared_bytes(&self, ..)` and `is_shared(bytes)`.
/// * debug_to_file = "path to an output file" - save generated code to a file for debug purposes.
/// * derive = "A, B, C" - put additional derives on generated types definitions.
/// * method_model = "move_*=deferred, rotate_*=deferred, _=immediate" - list of comma separated regex expressions and deferred or immediate keywords.
///   Deferred methods can answer right away or later with a provided request id.
///   Immediate methods have to answer right away and ideally do not block.
///   Underscore captures all the unmatched methods.
/// * property_model = "_=get_set" - list of comma separated regex expressions and value_on_changed or get_set keywords.
///   Depending on the application, it might be more convenient to store property directly as a context struct member and
///   use value_on_changed, so that generated code directly reads and writes to it. Notification method is called when the value is changed.
///   In other cases, get_set is more useful, allowing to represent GPIO pin as a bool property, for example.
/// * const_model = "BOARD|IDS=fn" - list of comma separated regex expressions (matching the whole name of a `const`
///   item) and const or fn keywords, `_=const` if absent. The server struct implements the generated
///   `<Trait>Consts` trait with the value of every `const` item, no handler is called: `const NAME: T = ..;` for a
///   Rust const (the default), or `fn name(&self) -> T` with `fn` for a value fixed at boot or link time (OTP, chip
///   id, build id). Names carry the trait item chain prefix: `BOARD` of `board: BoardInfo` is `BOARD_BOARD` /
///   `board_board`.
/// * lock = true - the server asks the device's lock (CBUS-26, `docs/advanced/lock.md`) before a handler that leaves a
///   lasting change: an item with the effect `persist`, `destructive`, `permanent` or `reset`, one of a `ww_dfu` trait
///   or one without a known effect. The server struct has `fn node_lock(&self) -> &wire_weaver::lock::NodeLock`.
///   Needs `ww_device`'s feature `lock`. Absent: no lock, and no code for one.
/// * global_paths = "full" | "compact" | "none" - which global trait paths (`PathKind::GlobalFull`, `GlobalCompact`) the
///   server resolves itself (SRV-53, `docs/nomicon/addressing_resolving.md`). Absent: "compact" without introspection (only the traits'
///   `ww_global` ids; the client resolves a `GlobalFull` path from the bundle it finds by API hash, so a trait
///   without an id is reached only through a host that has the bundle; SRV-61, SRV-97), "none"
///   with it (the client resolves them from the introspection data). "full": also a `const` table of 32-bit hashes
///   of crate and trait name, no names in flash. A path the server
///   doesn't resolve is answered with `TraitNotFound`.
/// * introspect = "no_docs" | "with_docs" | "disabled" - whether the server answers introspection requests with the
///   API's `ww_self` bundle (`WW_SELF_BYTES` in flash), with doc comments or without. Absent: disabled.
/// * introspect_compression = "lz4" | "none" - keep `WW_SELF_BYTES` compressed (INT-16, `docs/api/introspection.md`):
///   LZ4 blocks made at build time (`ww_self::compressed`, `WWz4` magic), sent like a plain bundle, decompressed by
///   the client. The device carries no decoder; API hashes are those of the uncompressed bundle. Absent: none.
/// * bundle = "no_docs" | "with_docs" - emit `pub const <ROOT>_BUNDLE: [u8; N]`, the API's whole model as shrink_wrap
///   bytes of `ww_self::ApiBundleOwned`, dependency types included (API-73, `docs/api/json.md`), for a program that
///   needs the model at run time (`ww_json`'s codec) without the source. Works in the API crate itself,
///   `ww_codegen!(crate :: Api, bundle = "no_docs")`, and with no server or client.
/// * chorus = robot_bus_api::Robot - the bus API (`#[chorus_bus]`) this server is a node of (CBUS-3,
///   `docs/api/chorus.md`): generates `CHORUS`, the table `ww_chorus::Node` serves the bus's roles from, and a const
///   per `group!` (`CHORUS_LEG`). A bus with a `schedule!` adds `CHORUS_SCHEDULE`, its slots (CBUS-23). Needs
///   `server = true`.
/// * not_observed = ["status", "bus"] - `+observe` properties, or traits with them, this server doesn't observe
///   (SRV-132, `docs/advanced/observe_device.md`), by their path from the API root: no state for them, observing one is
///   refused with `NotObservable`. With all of them named, no `observe_state()` is needed.
/// * medium = "crate::Medium" - type (usually an enum) telling handlers which medium (USB, CAN, ...) a request came from,
///   `()` if absent. Every handler gets `cx: &mut wire_weaver::Context<'_, impl EventOut, Medium>` (`BlockingEventOut`
///   if `use_async = false`) as the first argument, with request seq, medium and a way to send stream updates.
#[proc_macro]
pub fn ww_codegen(args: TokenStream) -> TokenStream {
    let args = parse_macro_input!(args as ww_impl_args::ApiArgs);
    ww_api::ww_api(args).into()
}

/// Generate types definitions, serdes and trait client or server side code.
///
/// See [ww_codegen!] for supported arguments.
#[proc_macro]
pub fn ww_impl(args: TokenStream) -> TokenStream {
    let args = parse_macro_input!(args as ww_impl_args::ApiArgs);
    ww_api::ww_impl(args).into()
}

/// Define a ww_trait. All the work is done inside ww_codegen! / ww_impl! macros, which load the appropriate .rs file
/// again through a file system or from crates.io, find this marker and parse the trait definition.
///
/// In place, this macro leaves a Rust trait of the same name that only describes the API, so that rustdoc shows it with
/// all its resources (see `ww_api::api_doc`), and `*_FULL_GID` / `*_COMPACT_GID` consts with the API version.
///
/// Example:
/// ```ignore
/// use ww_api::prelude::*;
///
/// #[ww_trait]
/// pub trait BuildInfo {
///     fn date() -> u32;
///     fn compiler_version() -> String;
/// }
/// ```
///
/// Global IDs: a trait with an id in the [ww_global registry](https://github.com/vhrdtech/ww_base/tree/main/ww_global)
/// (keyed `crate::Trait` in `wire_weaver_gid.json`) gets it in its `*_COMPACT_GID` const, looked up by name; the
/// number is never written in code.
#[proc_macro_attribute]
pub fn ww_trait(attr: TokenStream, item: TokenStream) -> TokenStream {
    ww_trait::ww_trait(attr.into(), item.into()).into()
}

/// Define an API entry point (root level), otherwise the same as [ww_trait]. Its wire version lives in the crate's
/// `Cargo.toml` (EVO-31), line 2, revision 3 here; a new API starts at `w1.0`:
///
/// ```toml
/// [package.metadata.wire_weaver]
/// wire = "w2.3"
/// ```
///
/// Peers on one line talk, `#[since = "w2.1"]` names the revision that added an item. The crate version is Cargo's
/// alone. A test crate (`publish = false`) may give it in the attribute instead, `#[ww_api_root(wire = "w2.3")]`:
/// several roots in one crate standing for different lines. It is refused in a crate that can be published, and
/// when the crate's `Cargo.toml` declares a different one.
///
/// `#[ww_api_root(detail = Holder)]` (API-80) names the type of the typed details of the device's common errors
/// (`ww_error::Detail::Typed`): `InUse { by }` can say which part holds a resource, and handlers return
/// `wire_weaver::Error<'_, E, Holder>`. It is an evolvable enum or struct without a lifetime parameter; with
/// `display`, clients print its variant's doc line.
///
/// `#[ww_api_root(own_definitions = "left_out")]` (INT-31) leaves the traits and types of this crate that its own
/// `api_snapshots/` have out of the introspection data, for a device short of flash: a host without that snapshot
/// shows holes in their place. The default, `"sent"`, leaves out only what other crates' snapshots have.
///
/// Next to `*_FULL_GID`, the trait gets a `*_WIRE_VERSION: ww_version::WireVersion` const.
#[proc_macro_attribute]
pub fn ww_api_root(attr: TokenStream, item: TokenStream) -> TokenStream {
    ww_trait::ww_api_root(attr.into(), item.into()).into()
}

/// Define the API of a Chorus bus (CBUS-1), an API root like [ww_api_root], with the same arguments and wire version.
/// Its `ww_impl!` items are the roles: traits that nodes on the bus serve, each with an id in the `ww_global` ledger,
/// which is how the bus names it. Beside them it declares what the nodes share:
///
/// * `group!(leg[4]: Joint, members = 3)`: groups of nodes serving the role of trait `Joint`, each member with a rank;
///   a request to a group names no trait. `group!(spine: Joint, members = 2)` is a single group. 30 groups at most.
/// * `sync!(step: joint.torque, joint.limits.max)`: a sync point and the properties of roles whose writes wait for
///   it; `sync!(tick)` stages nothing.
/// * `liveliness!(joint, within = 20 ms)`: the nodes of the role `joint` publish one of its items at least that
///   often (`us`, `ms` or `s`), and a host flags a node that doesn't (CBUS-10). Once per role.
/// * `schedule!(control, every = 10 ms, at_least = 500 kbit/s / 2 Mbit/s, head.tilt, keep leg.angle)`: each member of the
///   groups sends its item in a slot of its own, once in a period of 1 ms to 1 s of the shared clock (CBUS-23).
///   `at_least` is the slowest bit rate, with the one of the data phase for CAN FD; `keep` repeats a value that was not
///   renewed. Once per bus. It doesn't compile when the slots don't fit into the period, a value has no fixed size or
///   needs two frames, or an item is no property that nodes publish.
///
/// None of them takes a resource id. Groups and sync points are numbered by their order, so new ones are appended.
#[proc_macro_attribute]
pub fn chorus_bus(attr: TokenStream, item: TokenStream) -> TokenStream {
    ww_trait::ww_api_root(attr.into(), item.into()).into()
}

/// `#[moved_from(old_crate::path::Name)]` on a struct or enum (EVO-97): the type was declared there before, in another
/// crate or under another name (`#[moved_from(crate::OldName)]` for a rename in this crate), one attribute per
/// earlier place. The item is left as it is; the walker reads the attribute into the crate's snapshot, and the
/// evolution checker (`ww api check`, `ww api diff`) then takes a definition with the old identity for this one, still
/// comparing their shapes: a changed byte stays a break. A marker line of `exact_units::unit!` and its siblings takes
/// it the same way, inside the macro.
///
/// On a resource of a `#[ww_trait]`, `#[moved_from(w2.1, Thermo::self_test)]` is EVO-40's, read by `ww_trait`.
#[proc_macro_attribute]
pub fn moved_from(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = proc_macro2::TokenStream::from(attr);
    let item = proc_macro2::TokenStream::from(item);
    match syn::parse2::<syn::Path>(attr.clone()) {
        Ok(_) => item.into(),
        Err(_) => syn::Error::new_spanned(
            &attr,
            "expected #[moved_from(old_crate::path::Name)], or #[moved_from(crate::OldName)] for a rename in this \
             crate",
        )
        .to_compile_error()
        .into_iter()
        .chain(item)
        .collect::<proc_macro2::TokenStream>()
        .into(),
    }
}

/// `#[full_enum("reason")]` on an enum (EVO-115): every number of its `ww_repr` is given out on purpose, so
/// `ww api check` doesn't warn that it can't get another variant. The item is left as it is; the walker reads the
/// attribute for the evolution checker. Without a reason it does not compile.
///
/// ```ignore
/// #[full_enum("a contact is open or closed")]
/// #[derive_shrink_wrap(ww_repr = u1)]
/// pub enum Contact {
///     Open,
///     Closed,
/// }
/// ```
#[proc_macro_attribute]
pub fn full_enum(attr: TokenStream, item: TokenStream) -> TokenStream {
    full_enum::full_enum(attr.into(), item.into()).into()
}

/// Create FullVersion with the crate name and major.minor.patch numbers during compile time.
#[proc_macro]
pub fn full_version(item: TokenStream) -> TokenStream {
    version::full_version(item.into()).into()
}

/// The crate's own saved API snapshot as consts, read when the crate compiles (EVO-86):
/// `pub const SNAPSHOT_BUNDLE: &[u8]`, the shrink_wrap bytes of the `ww_self` bundle that
/// `api_snapshots/<crate>_<major>_<minor>_<patch>.ron` stands for, and `pub const SNAPSHOT_API_HASH: [u8; 8]`, its
/// API hash.
///
/// For a types crate (an API crate, or a crate of wire types without `#[ww_api_root]`) whose bundle goes into a file
/// or a message that describes its values. The crate's own definitions are in full, other crates' are named by crate,
/// version and signature and read from their own snapshots, so no other crate's source is walked. The bytes are those
/// of the saved file, the same wherever the crate comes from (path, git or crates.io). A missing snapshot is a compile
/// error naming `ww api save`; whether the saved snapshot still matches the source is the evolution check's job.
///
/// `own_snapshot!(root = "wire_v2::Thermo")` takes the snapshot of one API root of a crate with several (EVO-38): the
/// newest one saved by this crate version or an earlier one.
#[proc_macro]
pub fn own_snapshot(item: TokenStream) -> TokenStream {
    own_snapshot::own_snapshot(item.into()).into()
}

/// The crate's API bundle made from its source when it compiles, with every definition in-line, as consts:
/// `pub const SOURCE_BUNDLE: &[u8]`, the shrink_wrap bytes of the `ww_self` bundle, and
/// `pub const SOURCE_API_HASH: [u8; 8]`, its API hash, and `pub const SOURCE_WIRE: Option<ww_version::WireVersion>`,
/// the crate's wire version as its `Cargo.toml` declares it (`None` without one), what `ww api check` reads (EVO-91).
///
/// For a crate whose values travel with their description while its saved snapshot may lag behind (a build between
/// two releases): a reader decodes them with this bundle alone. The crate is walked as for its snapshot
/// (`wire_weaver_core::load_crate`); the definitions of other crates it uses are walked from their source and put back
/// in-line (`wire_weaver_core::load_crate_inlined`). Every crate is read at the commit or version the build's
/// `Cargo.lock` pins, which rustc's view of the build (`--extern`, dep-info) confirms, also when the crate is a git
/// dependency of another workspace. A build script can't tell which lock that is, so it can't make this bundle.
///
/// A definition that can't be put back (its source has no definition of the signature the bundle names) is a compile
/// error. `source_bundle!(root = "wire_v2::Thermo")` makes the bundle of one API root of a crate with several.
#[proc_macro]
pub fn source_bundle(item: TokenStream) -> TokenStream {
    source_bundle::source_bundle(item.into()).into()
}

/// The bundle of one struct or enum of the crate, as a `&'static [u8]` expression made from the source when the crate
/// compiles (EVO-114): the shrink_wrap bytes of a `ww_self` bundle with only what the type reaches, every definition
/// in-line, docs included.
///
/// ```ignore
/// pub const TEXT_MODEL: &[u8] = ww_api::type_bundle!(crate::settings::Text);
/// ```
///
/// For a program that gives another one a type to show and edit: its values are decoded, shown and written with these
/// bytes alone. `ww_self::generics::prepare` checks them, `ww_self::ApiBundleOwned::described_type` finds the type, `ww_json::Codec` reads and writes its
/// values as JSON and TOML. The crates whose definitions are put in are read as for [source_bundle!]. A path that is
/// not from the crate root, a type of another crate and one with type or const parameters are compile errors.
#[proc_macro]
pub fn type_bundle(item: TokenStream) -> TokenStream {
    type_bundle::type_bundle(item.into()).into()
}

/// The wire version the crate's `Cargo.toml` declares, as a `ww_version::WireVersion` expression read when the crate
/// compiles (EVO-91): `[package.metadata.wire_weaver] wire`, the line `ww api check` compares with the snapshots.
///
/// ```ignore
/// pub const VERSION: ww_version::WireVersion = ww_api::wire_version!();
/// ```
///
/// For a crate whose values are stored and which has no `source_bundle!()` and its `SOURCE_WIRE` (a crate that
/// embeds its saved snapshot with `own_snapshot!()`): the version it states can't differ from the declared one. A
/// crate that declares none, or a line that does not read, is a compile error. `wire_version!(root = "wire_v2::Thermo")`
/// reads the line of one API root of a crate with several (`[package.metadata.wire_weaver.roots]`).
#[proc_macro]
pub fn wire_version(item: TokenStream) -> TokenStream {
    wire_version::wire_version(item.into()).into()
}

/// The API snapshots of every crate the build's `Cargo.lock` lists that has an `api_snapshots/`, as a
/// `ww_snapshots::Set` expression, read when the crate compiles: for an application that resolves the skipped
/// definitions of a device with nothing on disk and no network (EVO-90).
///
/// ```ignore
/// static SNAPSHOTS: ww_snapshots::Set = ww_api::snapshot_set!();
/// ww_snapshots::embed(&SNAPSHOTS);
/// ```
///
/// The calling crate depends on `ww_snapshots`. Every snapshot file is read and checked here, the set holds the
/// shrink_wrap bytes; the superseded definitions next to them are embedded too. The lock is the one rustc's view of
/// the build confirms (`--extern`, dep-info), also when the crate is a git dependency of another workspace.
/// `snapshot_set!(siblings_of = "ww_std_cli")` adds every crate with snapshots at the top of the repository that
/// package comes from, so the crates of a repository none of the lock's packages depends on are in too.
///
/// The crate compiles again when the lock or a file read changes. A snapshot file added to a crate already in the set
/// is seen at the next compile of the crate.
#[proc_macro]
pub fn snapshot_set(item: TokenStream) -> TokenStream {
    snapshot_set::snapshot_set(item.into()).into()
}

/// Create CompactVersion with the global id and major.minor.patch numbers of this crate during compile time:
/// `compact_version!(Trait)` for `this_crate::Trait`, `compact_version!()` for the crate itself. `None` when the
/// [ww_global registry](https://github.com/vhrdtech/ww_base/tree/main/ww_global) has no id for it.
#[proc_macro]
pub fn compact_version(item: TokenStream) -> TokenStream {
    version::compact_version(item.into()).into()
}
