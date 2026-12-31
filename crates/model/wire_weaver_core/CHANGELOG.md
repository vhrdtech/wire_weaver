## Unreleased

### Breaking

- `GenServerConfig` and `ServerScaffoldConfig` have a field `lock`; `false` keeps what they did (CBUS-26).
- The scaffold prints `ARMS` with `with_arming` for every API with a `#[lifecycle(..)]`, no `HOLDS` any more (SRV-118).
- Clients of firmware have no `hold_path()` any more: `arm_path()` is the path that arms the level (SRV-118).
- Clients have no `hold(who)` any more: mount `ww_arming::Arming` in the level and call `arm(who)` (SRV-118).
- `cmd` of a generated level's client is a `Cow<Commander>`: fill it with `cmd.for_level()` where you build one (SRV-129).
- `GenServerConfig` and `ServerScaffoldConfig` have a field `not_observed`; `vec![]` keeps what they did (SRV-132).
- `GenServerConfig` and `ServerScaffoldConfig` have a field `holds`; `true` keeps what they did (SRV-118).

### Features

- A server with `lock` asks the device's lock before items that leave a lasting change, by their effects (CBUS-26).
- A credit sink asks the lock when a session starts: a transfer may finish after the lock closed (CBUS-26).
- `removed_with` reads the types that a crate says left with a removed variant (EVO-120).
- Servers have `ARMING` for an API with safe values and without `ww_arming::Arming`: nobody can arm its levels (SRV-122).
- `not_observed` in `GenServerConfig` and `ServerScaffoldConfig` leaves `+observe` properties out of a server (SRV-132).
- A server without `observe_state()` gets a compile error that names the fixes (SRV-132).
- Servers take the API's tag off a request into a mount slot: `MountRequest::api`; a tag elsewhere is refused (SRV-129).
- `<Root>ByPath` passes a request with `PathOp::in_mount` to the slot's view for that API (SRV-129).
- Servers answer `MountAnswer::Changed` of a slot's handler with `MountChanged`, or `Unavailable` without the feature `mounts` (SRV-129).
- Clients get `arm(who)` for a level that mounts `ww_arming::Arming`, unless an item has that name (SRV-122).
- Clients of firmware get `arm_path()` for such a level: the path of the trait in it (SRV-122).
- An `#[optional]` mount of `Arming` is left out in a level without `hold = ..`; it was an error (SRV-122).
- Servers get `SLOT_<PROPERTY>` for each property they have in the bus's schedule, for a `Slot` of the firmware (CBUS-23).
- `schedule!` in a `#[chorus_bus]` root; servers of such a bus get `CHORUS_SCHEDULE`, its table of slots (CBUS-23).
- The API model accepts `custom_wire_hash`, a directive of shrink_wrap types it has no use for (SRV-121).
- `encode_answers!` writes constant answers in a build script; `const_model = "NAME=encoded"` serves a `const` item from them (SRV-121).
- A level with `ww_arming::Arming` gets a place in `ARMING` and a getter of `state`, no handlers (SRV-122).
- An API with `Arming` in one level that can be held needs it in all, none inside another (SRV-122).
- `ww api scaffold` prints `ARMS` in place of `HOLDS` for an API with `Arming` (SRV-122).
- Servers with `holds = false` have no table and no `lifecycle_gate`, and get `write_start_values` (SRV-118).
- `SourceNotes::full_enums`: the enums marked `#[full_enum("reason")]`; one without a reason is an error (EVO-115).
- Each level of a generated server has a key made of its names; two levels with one key don't compile (SRV-118).
- A generated `std_client` has `hold(who)` on each level that declares a hold (SRV-118).
- `client = "embedded"`: a level with a declared hold has `hold_path()` (SRV-118).
- `#[lifecycle(..)]` and `#[safe(..)]` are parsed, checked and stored in the API model (API-85).
- Servers of an API with `#[lifecycle(..)]` or `#[safe(..)]` get `PLACES`, `Levels` and the checks of holds (SRV-118).
- A level that names no hold keeps its parent's terms, also with `steps` or `#[safe]` of its own (SRV-118).
- A holder's own value for a property with the effect `unprotect` or `permanent` is refused (SRV-118).
- An element past `hold_elements` refuses everything that isn't a read; more labels than `hold_elements` don't compile (SRV-118).
- `ww api scaffold` prints `HOLDS`, `lifecycle_gate` and the driver of each level with steps (SRV-118).
- `client = "embedded_bus"`: the requests of a bus node to roles, groups and nodes, without an allocator (CLT-130).
- An async `client = "embedded"` has methods that open streams, observe properties and open sinks (CLT-127, CLT-128, CLT-129).
- Generated servers have `runs_beside`; a `serve_trait` one takes credit items, Ack, Query and Resend through `&self` (SRV-116).
- `[package.metadata.wire_weaver] snapshots = false`: other crates' snapshots have this crate's definitions in-line (SRV-129).
- `load_type_inlined`: the bundle of what one struct or enum reaches, every definition in-line (EVO-114).

### Fixes

- `lock = true` on a device without a lasting change no longer warns that `node_lock` is unused (CBUS-26).
- A slot's reply that a long global-path call leaves no room for goes out as an event, and is not lost (SRV-129).
- An element from `<array>_by(key)` in a mount view fails with `MountChanged` once another API is mounted (SRV-129).
- Generated code names a trait of a private module by its `pub use inner::*` re-export; it did not compile (API-88).
- `commit_staged()` of async firmware clients compiles: its path had one element too many (CLT-14).
- An API crate nested inside another crate's directory finds its workspace.
- A held level without a writable property no longer gives an `unreachable_code` warning in the generated server (SRV-118).
- Generated `next_wake` pauses when the link did not take the end of a removed observed element (SRV-118).
- `poll_properties` drops a value longer than the link takes, and sends the others of its level (SRV-118).
- `ObserveState::link_up` ends the pause after refused updates, for a host that is back (SRV-118).
- A `serve_trait` server's reliable streams take Ack, Query and Resend as a device does (SRV-115).
- A generated client's `new()`, `config()`, `attachment()` and a level accessor get a doc; `disconnect()`'s was garbled (TEST-47).

### Changed

- The serializers of plain streams share one copy of their framing: less flash for each stream (API-41).
- Generated `poll_properties` counts older batches dropped for a batch that doesn't serialize as missed (API-52).
- A generated level update takes `wire_weaver_client::observe::Instant`: std's on a PC, the page's in a browser (CLT-56).
- With `no_alloc = false`, a user error or stream opening over the limit answers `REPLY_OVER_LIMIT`, as a long reply does (SRV-107).
- Generated by-path calls read their arguments with `by_path::decode_args` (SRV-105).
- `convert_case` dependency raised 0.11 to 0.12, matching `egui_tabular`'s `tabular_derive`.

### Breaking

- `transform::skip_known` takes an `OwnDefinitions`: pass `OwnDefinitions::Sent` (INT-31).
- Introspection data has the root API crate's definitions whole: it grows, and API hashes change (INT-31).
- A local trait has a function for a stream whose open returns a plain value: implement it, and drop its hand-written handlers (CLT-57).
- `GenClientConfig` and `GenClientConfigRaw` have a `slot_len`; the raw one's `client_struct_path` is an `Option` (CLT-117).
- `ClientModel::Raw` and `ClientModel::no_alloc` are removed: the code they made never compiled (CLT-14).
- `Authorized`'s `observe_<name>` also asks `Access::Read` of the property (SRV-108).
- Generated replies carry the request's `Route`; a `serve_trait` backend forwards `process_bytes` to `process_request_from` (TR-28).
- `parse_root_args` replaces `parse_wire_arg`; the walker reads `detail = Type` into `ApiBundle::detail` (API-80).
- A `serve_trait` server of an API with sinks implements `ServesSinks` and drops its hand-written sink handlers (CLT-76).
- A `serve_trait` server drops its hand-written batched stream handlers: they are generated now (CLT-89).

### Features

- `ClientModel::EmbeddedAsync`: the client of `client = "embedded", use_async = true` (CLT-14).
- `ClientModel::EmbeddedBlocking`: the client of `client = "embedded", use_async = false` (CLT-14).
- `ClientModel::Requests` and `SlotLen`: the description of an API's requests and its longest message (CLT-117).
- `liveliness!(role, within = 20 ms)` in a `#[chorus_bus]` root; the generated bus client watches it (CBUS-10).
- `ClientModel::StdBusClient`: the typed client of a `#[chorus_bus]` root, a type per role and group (CBUS-4).
- Generated `<Root>ByPath` observes a level's properties (CLT-111).
- Generated `reply_room`: the scratch length a request needs. Longer answers go into a buffer of their own (SRV-107).
- `chorus` works with `no_alloc = false` too (CBUS-14).
- `chorus = bus_api::Bus` generates the table of the bus roles a server has (CBUS-3).
- `sync!` refuses a property that is not `#[staged]` (CBUS-3).
- A `#[chorus_bus]` root fills `ApiBundle::bus` from its `group!` and `sync!` items, checking roles have `ww_global` ids (CBUS-1).
- Generated clients have `commit_staged()` on every level with a `#[staged]` property at or under it (API-66).
- `StagedState` and `ww_commit` for APIs with `#[staged]` properties: a commit runs their handlers (API-66).
- `#[staged]` on an rw or wo `property!` is read into the API model, refused elsewhere (API-66).
- `codegen::promise_client::gen_promise_client`: the promise client of a local trait (CLT-102).
- The crate walker reads a `ww_api::Verbatim<T>` field as its `T` (EVO-104).
- `#[ww_api_root(short_name = "pw")]` declares the device's short name; `API_ID` carries it as `n=pw` (API-81).
- `<Root>ByPath<T>` opens and resumes batched streams: items one by one, a timed one as its `Timed` value (CLT-89).
- `serve_trait` serves batched streams: the trait's items go out in batches, sealed by `Serves::batch_limits` (CLT-89).
- Batched streams get a `<name>_batch` serializer: one event carrying a batch of items (CLT-89).
- `<Root>ByPath<T>` opens and resumes counted and reliable streams, items with their positions (CLT-88).
- The crate walker reads `shrink_wrap::ArrayVec<T, N>` as a `MaxLen<Vec<T>, N>`, the same bytes (EVO-103).
- A `MaxLen` bound, an array length or a const argument takes a typed const's number, `{ MAX_LEN.get() as usize }` (API-75).
- `EnumSet<E>` in fields, arguments and properties; an enum deriving only `EnumSetType` needs no `ww_repr` (INT-27).
- `char` in struct fields, method arguments and returns, properties and streams (INT-26).
- Generated servers pass a handler's common error to `common_error` as is, one copy per detail type: 80 to 90 B less flash at `fw-z` with a typed detail (API-80).
- The generated client registers the root's detail type, so its common errors print the detail's doc line (API-80).
- Handlers, `serve_trait` servers and the scaffold type common errors with the root's detail type (API-80).
- `RawUnsized`, `ww_error::RawDetail` and `Infallible` map to the model; servers send common errors raw (SRV-98).
- Codegen includes each snapshot it read and every walked directory's index, so changed snapshots rebuild the crate (EVO-98).
- The walker reads `#[moved_from(old_crate::path::Name)]` on structs, enums and marker lines into `ApiBundle::moved_types` (EVO-97).
- Local traits have sinks, taking `items: ItemSource<T>`; `serve_trait` servers feed them the host's writes (CLT-76).
- `Authorized` code asks a sink's call as a `Stream` open, then each item as a `Write` carrying it, as a server does (CLT-76).
- A root's local trait gets `<Root>ByPath<T>`: the API by path with bytes, any implementor, sinks included (CLT-90).
- Codegen keeps each device bundle in `~/.wire_weaver/snapshots/bundles/` as a `.swb` file named by API hash (INT-22).
- A mount slot handler may answer `MountAnswer::Replied`, sent as the request's reply; the scaffold returns `MountAnswer<'_>` (SRV-66).
- Local traits have `<slot>(cx)`, a `SlotView`, for mount slots, and keyed functions for `mounts!` (CLT-87).
- `GenServerConfigRaw::positioned_stream_handlers`: handlers open, resume and read counted and reliable streams (CLT-77).
- A reliable stream's serializer has `<name>(head, value, buf)`, as a counted one does (CLT-77).
- Local traits give batched streams, a timed one as `Timed` items; `serve_trait` leaves their handlers to the server (CLT-77, CLT-89).
- Local traits give counted and reliable streams as `Positioned` items with `<name>_resume(cursor)`; `serve_trait` serves them (CLT-77).
- Local traits have `observe_<name>` for `+observe` properties, an `ItemStream`; `serve_trait` servers watch it (CLT-58).
- `Authorized` code runs the implementation with the principal the hook named in its `CallContext` (SRV-95).
- `Authorized` code gives the hook each call's arguments or written value, encoded only when asked (SRV-93).
- `#[track(state, dims(..))]` (API-74): a stream recorded as a state track; the macro refuses `flags` with it.
- `declared_wire`: the wire version a crate's `Cargo.toml` declares, for a root too, read from the manifest alone (EVO-91).
- `load_crate_inlined`: a crate's or root's bundle with other crates' definitions put back from their source, by the build's lock (EVO-89).
- Crate and root snapshots keep the crate's `#[derive(Settings)]` groups: slots, retired slots, defaults as text (EVO-87).
- `ww api scaffold`'s w0 note says breaks are free for calls only, and stored types need w1 (EVO-41).
- `ww api scaffold`'s w0 note says `ww api save` keeps a preliminary snapshot (EVO-41).
- Servers with mount slots get `has_global_trait`, `<SLOT>_API_PATH` and `ext_api_path` (SRV-82).
- Generated servers emit `WW_SELF_BYTES_NO_DOCS` beside `API_HASH_NO_DOCS`: the uncompressed, docless model that hash covers (SRV-81).
- Mount slots (SRV-76): server handlers `get_<slot>_presence` and `<slot>_request` (an `Observe` below `api` included), scaffold, observe, the client's `MountSlot` accessors.
- Generated root clients have `on_mount(&MountView)`: the client of an API mounted in another device (CLT-84).
- `codegen::bundle::gen_bundle`: an API root's whole model, dependency types inline, as a byte const (API-73).
- `keyed!` takes a key that borrows (`DetectorName<'i>`), and refuses one without `owned` in its `derive_shrink_wrap`, naming the missing `<Name>Owned` (API-72).
- A type's `elide_defaults` directive (SW-85) is accepted; the API model's writers still write every field (INT-10).
- `#[track(points | spans | series, dims(..), flags)]` on streams and traits, into `Meta::track` (API-71); refused on other items, a series must hold numbers.
- Every level's local trait is implemented for `wire_weaver::authorize::Authorized<T, A>`: each function asks the hook with its access, path and steps (effects and metadata of the model, as constants), accessors wrap the levels they hand out (SRV-72).

### Performance

- An async server keeps no `BufReader` in its future while a handler waits: 24 bytes less (CBUS-3).
- A server without mount slots carries no code for a slot's whole reply (SRV-66).

### Documentation

- Crate-level docs and a comment on the `std` feature.

### Miscellaneous Tasks

- Generated servers after STD-16 cost 444 B more flash at `fw-z` sync (the floor, the common error event's writer) and 41 B more per property, nothing more per call or stream; numbers in the `ww_client_server` changelog.

### Fixes

- Generated code names a struct with `ArrayVec` or `ArrayString` fields without a lifetime, as its source declares it (EVO-103).
- Code generated into a library names no crate only a dev-dependency reaches: an alias instead, or a normal re-export (API-79).
- Generated code names a type by its alias where the expansion's crates are out of reach: no `exact_units` dependency needed (API-45).
- `global_paths = "compact"` compiles in a `serve_trait` server, whose not-found answer is an expression (SRV-53).
- A `MaxLen`, `ArrayString` or array length takes a const imported by name, by glob or by path (API-75).
- A type imported through the root's glob re-export from a sibling module resolves; it failed as leading back (API-76).
- `ww_codegen!(my_api::Trait, ..)` works in `my_api`'s own tests, examples and benches (API-77).
- `load_crate_inlined` walks the crates a walked dependency names when a signature needs them: `source_bundle!()` on an API with `mount!` no longer fails on `ww_version::FullVersion` (EVO-93).
- The crate walker reads `shrink_wrap::ArrayString<N>` as a string of at most `N` bytes; it failed on `usize` (EVO-87).
- A local trait generated in its API crate (`crate :: Api`) names crates reached through a re-export, so `ww_si::Fixed` items compile (CLT-57).
- Async `no_alloc` servers compile with several borrowed observed getters: `poll_properties` reads each getter in place (SRV-83).
- `poll_properties` keeps no value caches; async getters without a size bound are read twice, like sync ones (SRV-83).
- `ww api scaffold` writes unit types as `ww_si::Fixed<ww_si::units::..>`, not `exact_units::..`; `load_with_hints` fills `CratePaths::item` (TOOL-3).
- Unit-suffix hints suggest `ww_si::Fixed` and `ww_si::` aliases, not `exact_units::` (TOOL-22).

### Breaking

- `global_paths` left out is `"compact"` without introspection: traits without `ww_global` ids need the host's bundle; `"full"` keeps the table (SRV-97).
- Local implementations of APIs with mount slots implement `<slot>(cx)` and the `mounts!` keyed functions (CLT-87).
- The `WireWeaverAsyncApiBackend` impl `serve_trait` generates takes `&mut EventQueue<'_>` (SRV-66).
- That impl's `Lock` is `CriticalSectionRawMutex`, so its future stays `Send` on a host runtime (SRV-66).
- In a build script the crate walker reads only the script's own package: `load_dep`, `dependency_dir` and a walk reaching a dependency fail with `ww_snapshots::rustc::LeavesBuildScript`, naming `source_bundle!` or `ww_codegen!` (API-14).
- A local trait whose API has a nested level needs `#[ww_trait(local = "Name")]` on that level's definition (CLT-58).
- `#[effect(..)]` is required on every method, writable property and sink, on the item or its trait (API-58); the codegen refuses an API without it.
- Generated multi-request code builds each item's `Request` with `context: Default::default()` (SRV-47, EVO-84): an item carries no context of its own; the request around it does.
- `method_model`/`property_model` strings with text pest used to skip (typo, `;`, `+model`, `a=x b=y`) no longer compile.
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- Server codegen on the new handler signatures (STD-16, SRV-63): `Result<T, wire_weaver::Error<'_, E>>`, `Result<T, CommonError<'_>>` for plain items, deferred `_send_return(out, reply_to, output)`; a stream function may return plain `T`; `#[errors(..)]` takes `CommonError(Busy, ..)` entries on any item, its own names only with an error type; `Result<T, CommonError>` and a property error type `CommonError` are refused; `ww api scaffold` prints the new signatures.
- Generated servers and clients name `CommonError` and the other types of `shrink_wrap`, `ww_error` and `ww_version` an API crate uses without depending on them through `wire_weaver::ww_api::<crate>` (API-68) instead of `wire_weaver::<crate>`, as `wire_weaver` no longer re-exports `ww_error` itself; a server or client crate on the matching `wire_weaver` needs nothing. The walker resolves such a crate through whichever prelude crate the manifest has, `ww_api` or `wire_weaver` (`PRELUDE_CRATES`, `PRELUDE_REEXPORTS` replace `WIRE_WEAVER_REEXPORTS`).
- Codegen leaves definitions out against the walked crates' own `api_snapshots/` only, through `ww_snapshots::Resolver` (EVO-80): `skip_known` takes the resolver, `CratePaths::crate_dirs` and `SourceNotes::crate_dirs` name those directories, and `wire_weaver_snapshots` is no longer a dependency. Codegen copies the snapshots it skipped against into `~/.wire_weaver/snapshots/`.
- `load_crate`, `load_root` and `CrateCache`'s versions of them return the traits, types and crates of a snapshot in canonical order (EVO-77): the trait list by name, then first use, then path. A snapshot no longer changes when code moves between files or is reordered. Snapshots saved before differ in order only; `ww api check` still reads them as `no changes`.
- The walker fills `ApiItem::identity` from `#[moved_from]` (INT-17): a renamed resource carries its oldest name in bundles and introspection data, so those bundles' bytes change.
- Server codegen (EVO-76): a multi request's per-item `Request` copies the new `reserved` bit beside `priority`, so generated servers need the matching `ww_client_server`. Handlers and `ww api scaffold` output don't change.
- Server codegen (EVO-73): the `StreamOpen` arms of a counted stream bind `raw` instead of `codecs` and call `ww_stream::codec::CountedState::open_session` / `resume_session`, so generated servers need the matching `ww_client_server` and `ww_stream`. Handlers and `ww api scaffold` output don't change.
- Generated servers and clients carry resource paths as `ww_client_server::ResourceIndex` (STD-115, the protocol's paths are typed): the index chain a handler of an item under a resource array takes is `[ResourceIndex; N]` (`index_chain[0].get().0` for the number), as are the `index_chain` arguments of `mark_changed_*` and `element_removed_*` (observe, API-63), the generated `valid_indices_*` functions and a sub-level client's `index_chain` field (`Vec<ResourceIndex>` for a shared one, CLT-68). `ww api scaffold` prints `_index_chain: [ww_client_server::ResourceIndex; N]`. The bytes on the wire are the same.
- `load_with_hints` returns a 4-tuple now, `(ApiBundleOwned, Vec<UnitHint>, Vec<UnreasonedSilence>, CratePaths)`: the new element is the `#[no_unit_hint]`s with no reason or an empty one (TOOL-35). `SourceNotes` has a new public field `unreasoned: Vec<UnreasonedSilence>`; a `SourceNotes { .. }` literal needs it.
- Devices name the definitions they leave out by the shape signature, then the signature with docs (16 bytes, 8 without docs), and leave one out when its shape matches the embedded snapshot, whatever its docs (EVO-69): a dependency's doc fix no longer keeps it in-line or changes `API_HASH_NO_DOCS`. Wire: the skipped references in introspection data and the API hashes change once. The local registry caches by shape; `shared_signature` (CLT-68) is the shape signature, the same values as before.

### Features

- `GenServerConfigRaw::async_valid_indices`: valid indices from `async fn valid_indices_..(&self, cx, ..) -> Result<ValidIndicesOwned, Failure>` (CLT-58).
- The local trait covers nested levels and resource arrays (CLT-58): a trait per level, `#[ww_trait(local = "..")]`, reached by accessors; `serve_trait` forwards every item.
- A `keyed!` array's local trait has `<array>_index_of`, `<array>_key`, `<array>_keys` and a provided `<array>_by`; `serve_trait` forwards them (CLT-58).
- `GenServerConfigRaw::keys_stream_handlers`: handlers open and close a `keyed!` array's `keys` stream (CLT-58).
- The std client of a `keyed!` array has `<array>_index_of(&key)` and `_blocking` (CLT-58).
- `load_root` and `CrateCache::load_root` load a root of `retired_roots` by name, to compare its kept module with its last snapshot (TOOL-33).
- `gen_local_trait` and `gen_local_trait_client_impl` take `send`: without it the trait, its companion and its streams drop `Send` (SRV-73).
- `codegen::serve_trait`: forwarding handlers, stream pumps and backend impls of a `serve_trait` server (SRV-49).
- Generated servers answer a handler's `Failed(Failure)` with its error kind (SRV-49).
- A server without a `receiver_model` gets `is_shared` (always false) and `process_shared_bytes` / `process_shared_from` that refuse at `REQUEST_NOT_SHARED` (SRV-12); firmware flash unchanged.
- `ServerScaffoldConfig::receiver_model` (SRV-65): the scaffold writes `&self` for shared items and the valid indices on their path.
- `receiver_model` (SRV-65): shared items get `process_shared_bytes(&self, ..)` and `is_shared(bytes)`; every server gets `process_request_from(origin, ..)`.
- `pattern_model::PatternModel<K>`: the `"pattern=keyword"` parser of `handler_model` and `receiver_model`; `HandlerModel` is an alias of it.
- `internal::{KeyedMacroArgs, array_index_ty, keys_ident}`: `keyed!` parsing for the derive's doc trait (API-67).
- Codegen stores device APIs under `WIRE_WEAVER_HOME` when set (EVO-80), `~/.wire_weaver` otherwise.
- Generated servers have `api_impl::WW_SELF_BYTES` also with introspection off (EVO-80), so a host or test can seed its cache with them; firmware that doesn't send them doesn't keep them.
- Client codegen of `keyed!(flow by FlowKey)` (CLT-72): `flow_by(&key)` gives the element's client (its index for an array of properties or streams), `flow_key(index)` and `flow_keys()`, each also `_blocking`. A client crate of a keyed API depends on `ww_keyed`.
- Server codegen of `keyed!(flow by FlowKey)` (SRV-62): handlers `flow_index_of` and `get_flow_key`, the key array's indices from `valid_indices_root_flow`, a `keys` stream the generated code opens and closes, `stream_data_ser().flow_keys_send` to announce a `KeyEvent`; `ww api scaffold` prints them. A server crate of a keyed API depends on `ww_keyed`. Refused: an item named `flow_index_of` or `flow_key` beside the keyed array, and in a keyed trait array an item named `index_of` or `key`.
- `keyed!(flow by FlowKey)` in a trait (API-67): parsed into an `ApiItemKind::Keys` item named `flow_keys` at its position. Refused: no array `flow` before it, a method or flat item, a second `keyed!`, a float in the key, a name clash.
- `#[no_unit_hint]` accepts a reason (TOOL-35): `#[no_unit_hint = "reason"]` on a struct/enum field, a `property!`/`stream!`/`sink!`/`ww_impl!` item, or for every argument of a trait method, `#[no_unit_hint(arg = "reason", ..)]` per argument. The bare forms stay accepted by default; nothing in `wire_weaver_core` ever errors on one. New `transform::unit_hint::UnreasonedSilence` (`item`, `example`) for a bare or empty one, found by `unreasoned_silence` alongside `UnitHint`'s `suggest`, re-exported as `wire_weaver_core::UnreasonedSilence`: `ww api check --strict` and `ww api scaffold --strict` refuse these (`wire_weaver_evolution`, `wire_weaver_cli`).
- `SourceNotes` has a new public field `definitions`, the walked bundle before other crates' traits and types were left out of it, for the evolution checker to find a dependency's definition that no embedded snapshot holds (EVO-67). It no longer derives `Default`, `PartialEq` and `Eq` (`ApiBundleOwned` has none of them); a `SourceNotes { .. }` literal needs the field.

### Features

- A const argument reads `EXPR as INT` (P2401#13nov-0531), so a bound names the crate's limit, `Count<Watch, u16, Range<1, { MAX_WATCHES as i64 }>>`, instead of repeating its number. The value is checked to fit `INT` and refused where Rust's `as` would change it (wrap, cut or flip the sign), with the value and the type in the error; `usize` and `isize` are taken as 32 bits. `const_expr_value` returns a `Result`, so an unreadable const argument names what it couldn't read (`no const X in lib.rs`, `300 doesn't fit i8`). Test: `a_const_cast_reads_as_its_value_if_it_fits`.

### Fixes

- The std client of an array of properties takes the element's index: `read_x(index)`, `write_x(index, value)`, `observe_x(index)` (CLT-58).
- A `serve_trait` stream whose trait stream ends sends `Close`, so the client's item stream ends too (SRV-49).
- Generated code names a type of `ww_api` itself as `wire_weaver::ww_api::X`, not `wire_weaver::ww_api::ww_api::X` (API-70).
- Model strings parse without pest: a string that used to parse wrongly without a word is now a `line:column` error; every model string in WireWeaver's repositories still parses.
- A numeric type without a Rust definition (`f16`, `UN`, `IN`, LEB, `UQ`, `IQ`, sub types, shift-scale) makes codegen return an error instead of panicking.
- `ww api scaffold` matches `handler_model` patterns against the item path codegen uses: items under an array of levels no longer carry `[]` (`channel.pulse`).
- `skip_known` refuses with `UnreadableDependencySnapshot` when a dependency's snapshot file exists but cannot be read, instead of silently inlining the dependency's whole API; `introspect_prepare` stops the build on it (EVO-82). Before, an old-format snapshot bloated a device's introspection data and could overflow flash with no error or warning.
- The crate walker in a git or path-patched dependency walks the commits the building workspace's lock pins, not its own lock's (API-14).
- Outside a build too (`ww api check`, the evolution checker): a crate walked in a git checkout the current workspace pins follows that workspace's lock (API-14).
- The walker finds a type reached through a glob import of a module that itself glob-imports another crate's module (API-68): a server's `use wire_weaver::prelude::*` sees `CommonError` through that prelude's `pub use ww_api::prelude::*`. Before, only a module that named the type itself was looked into, "Type CommonError not found". Test `a_glob_into_a_module_that_globs_another_crate`.
- The crate walker also reads a `[patch]` in the workspace's `.cargo/config.toml`, so a dependency developed beside
  the workspace no longer fails with "has no source".
- A `#[ww_trait]` moved into its own `pub mod` kept its root item (EVO-74, found splitting `ww_stdlib` crates into
  topic modules, P2401#13nov-0647b): `load_crate`'s whole-crate snapshot path scanned only the crate root file's
  own top-level items for a trait to give its own root item, and `convert_snapshot_item` (called for a `pub mod`'s
  contents) had no `Item::Trait` arm, so a sub-trait moved into its own module silently lost the root item other
  crates name it by (`a_crate::SubTrait`), while staying reachable only as a sub-level of whatever still used it
  with `ww_impl!` in the same crate. `convert_snapshot_item` now converts a trait the same way the top-level loop
  did (items/wire threaded through its `Mod` and reexport recursion), so a trait is found at any `pub mod` depth,
  as types already were. Test `a_subtrait_moved_into_its_own_module_is_still_a_root_item`.

- The compile error for `#[since]` on the design line names `docs/evolution/versions.md#w0-the-design-line`, where the rewritten Evolution chapter has it.
- A parameter default that names another parameter's associated type resolves (API-65, P2401#11nov-1946): `Niched<V, N>` (exact_units' `T = <V as RawValue>::Raw`) failed with `default of T of Niched ... Dependency not found`. A default is converted with the arguments before it in scope (`convert_generic_args`), and a projection, `<X as Trait>::Assoc` or `V::Assoc` through `V`'s bounds, resolves to the associated type of the `impl Trait for X` found in the trait's crate or `X`'s, in any module (new `transform::projection`; `CrateContext::trait_impls` indexes a crate's trait impls once, when a projection first looks into it, leaving out items whose `#[cfg]` is known false). A projection of a parameter of the generic definition being converted, or one no impl answers, is an error naming it.

- The codec walker reads every `CodecShape` (`markers::codec_shape`): `Table(def_list(&X))`, `Offset { zero }` and `MantissaExponent { radix, exponents, mantissas, mantissa_offset, exponent_zero, exponent_step }` besides `MuLaw` and `ALaw`. A table a `DEF` names (`def_list(&X)`, for `spare` too) is the array literal of a `const X` of the codec's module, numbers are literals, negated, parenthesised or `+`, `-`, `*` and `<<` of them, checked in `i128`; the walker evaluates no `const` code, and a computed table is refused naming it. Every whole-crate walk of exact_units failed on `CanFdDlc` before (`ww api save --dep exact_units`, `just save-snapshots`). A generic `impl<..> Codec` (`exact_units::codec::Transfer<Q, C>`, a definition per instance) gives its struct no definition, and an API using an instance is refused with an error naming it and STD-112. `exact_units_definitions_match_the_compiled_consts` checks every codec and every counted base against the compiled ones (dev-dependency features `levels`, `nuclear`).
- exact_units at c132f58 (UNIT-19, UNIT-6, wire change EVO-55): the codec marker walker (`markers::codec_shape`) reads `MuLaw` and `ALaw` (`PiecewisePower` is gone upstream, replaced by `CodecDef::curve`); a `CodecDef { .. }` DEF also names its `codes` (`CodeSpan::all::<T>()` for `u8`/`u16`/`u32`/`u64`/`i8`/`i16`/`i32`/`i64`, `CodeSpan::one(..)` or `CodeSpan { low, high }`) and `nominal` (`None` or `Some(CodeSpan ..)`); `curve` reads only as `None` so far (a transfer curve waits for the walker to read its segments). The `unit!`/`scale!` magnitude grammar gains the `m_u` keyword (exact_units NUM-32's atomic mass constant, needed to read exact_units' own `Dalton` unit). The type walker reads `exact_units::Fraction` (a `macro_rules!`-generated struct with no literal shape in its source, reached through `CodecDef::curve`) as a hardcoded stand-in (`ty::MACRO_SHAPED`, `WIRE_SHAPES`' style but for a type with no real shape struct to point at), its fields copied by hand from the `fraction!` macro body; kept in step until exact_units gives `Fraction` one.
- TOOL-22's unit-suffix hint (P2401#11nov-0946): a hint printed once per crate load instead of once per feature-set
  build or type reference (`Scratch::unit_hints` cleared on a discarded feature-growth retry, deduped once more at
  `SourceNotes` build time); `write_kib_s` and the other `_kib_s`/`_mib_s`/`_gib_s`/`_bytes_s`/`_bits_s` names read as
  a per-second rate (`Fixed<Per<Unit, Second>, ..>`) instead of plain seconds, the ambiguous `_per_s` suppressed
  instead of guessed; `shrink_wrap`'s `UVlq32`/`UVlq32Backfill`/`UVlq64`/`UNib32`/`INib32` and one level of
  `Option<..>` recognized alongside the plain integers; a field named after the unit alone or as its prefix
  (`bytes`, `bytes_written`); `_kb`/`_mb`/`_gb` and the compound `_mb_min`/`_mb_max`/`_mb_default` forms, the hint naming both the decimal (`Mega`) and binary (`Mebi`) choice since `MB` is ambiguous (`_mib` stays binary); and a doc-comment
  fallback for "in bytes", "in bits" and "in tenths of a percent" when the name gives no hint.

### Breaking

- Shared sub-level clients (CLT-68) lose their `const OBSERVE: bool` parameter (API-63): a level under a resource array is observable like any other, so `ChannelClient<'_, true>` / `<'_, false>` are both `ChannelClient<'_>`; code generic over `O` drops it. `GenServerConfig` has a new field `observe_elements` (`None` for the default).
- `markers::codec_curve` reads a codec's `curve` beyond `None` (STD-111): `Some(CurveDef { id, referred, unit,
  scale, low, high, segments })`, every `Segment`'s `CurveForm` (`Affine`, `Power` incl. its `scale`, `Exp`,
  `RationalPower`) and `ExpBase` (`E`, `Exactly`) a literal, every number a `Fraction` (`Fraction::ZERO`/`ONE`/
  `int(n)`/`new(num, den)`). No concrete (non-generic) `Codec` in exact_units sets `curve: Some(..)` yet —
  `Transfer<Q, C>`, the one that does, is the generic codec STD-112 already leaves uncollected — so this is
  forward infrastructure; `units::codec_def` still leaves `curve` out of the reconstructed `CodecDef` it hands to
  `decode`/`encode` (ww_self's own entry above), by design, not by gap.
- Generated server code follows `ww_client_server`'s typed numbers (STD-115): a batched stream's granted age goes out through `StreamOpened::with_max_age(Some(ww_client_server::ww_si::Micros::new(..)))`, a credit sink's buffer through `with_capacity(Some(ww_client_server::ww_si::Bytes::new(..)))`, observe grants as `ResourceIndex` and `observe::Budget`, and `in_each_array_id` is read with `.get()`. The same bytes; a firmware rebuilt with this codegen needs `ww_client_server` from this release.
- A timed batched stream's generated `<name>_push(to, value, t)` takes `t: Tm`, the stream's time point (`DeviceMicros<u32>` by default, STD-110), and `<name>_push_many(to, t0, dt, values)` takes `t0: Tm`, `dt: ww_si::TimeStep<Tm>` and returns `(Seal, usize)` (the last seal and the items lost), no `Option` any more: the step is in the type. The scaffold prints `Timed<Item, Tm>`. Generated clients name `PositionedStream<T, <Tm as TimePoint>::Full>` (and `Stream`) for a timed batched stream, so its items carry `t: Option<DeviceMicros<u64>>` (CLT-70).
- The walker reads a codec's spare codes (exact_units codec-niche, EVO-49): an `impl Codec`'s `DEF` names `spare: def_list(&[..])` of `CodeSpan::one(code)` or `CodeSpan { low, high }`, integer literals, a span upside down refused; a `DEF` without `spare` is refused. The parity test checks `MuLaw` and `MuLawSingleZero` against their compiled `Codec::DEF`.
- `load_crate_with_hints` and `load_root_with_hints` (and their `CrateCache` methods) are `load_crate_with_notes` and `load_root_with_notes`, returning a `SourceNotes` (`hints`, the unit-suffix hints as before, and `moved_from`, EVO-40) instead of the hints alone: use `notes.hints`.
- `#[since]` on w0, the design line, is refused (EVO-41): a root on `w0.x` accepts breaks, so a revision says nothing there. Remove the markers; items added after the first release (`w1.0`) take `#[since]`. A type shared by a w0 root and a released line of one crate (EVO-37) keeps its released lines' revisions; one naming line 0 is refused.
- The walker reads exact_units PT-4 (STD-108, EVO-48): an `impl Reference` beside a struct (its `NAME` literal and `HOW` as written) makes it a `MarkerDef::Reference`, and an `origin!`'s reference is that whole `ReferenceDef`, not its `MarkerId`; a `NAME` that isn't a string literal is an error naming the marker. The parity test checks `UnitZero`, `AmbientPressure`, `TaiScale`, `PosixScale` and `DeviceMonotonic` against their compiled `Reference::DEF`.
- `GenClientConfig` and `GenClientConfigRaw` have a `shared_sub_levels: Vec<SharedSubLevel>` field (CLT-68): code built with a struct literal adds `shared_sub_levels: vec![]` (every sub-level gets its own client, as before). `ClientModel` has a new variant, `StdSubLevelClient`: an exhaustive `match` adds an arm.
- The walker reads exact_units UNIT-9 (EVO-47): a dimension with a system before its colon (`[Gaussian: g 1/2, cm -1/2, s -1]`, the built-in `Si`, `Natural` and `Gaussian` by name, their bases by symbol) on `unit!` and `quantity!` lines, into a `DimOwned` of that system; exact_units' `Si`, `Natural` and `Gaussian` markers become `MarkerDef::System(SystemDef)`, and a unit or quantity of a system other than SI converts its system marker into the bundle. `SystemRef` is described by `MarkerId`'s shape (`WIRE_SHAPES`). A user's own system is refused until a walker-readable `system!` line exists.
- The walker reads exact_units UNIT-8 (EVO-45): `quantity!` lines (`= [kind] [dims][, complex|vector]` for a root, `: [kind] Parent` for a child) into `MarkerDef::Quantity`, and `quantity <Path>` on a `unit!` line (was `kind "<name>"`) into the `UnitDef`'s quantity id, the quantity converted so the bundle lists it; `Of` replaces `Phase` among exact_units' generic markers; `exact_units::QuantityRef` is described by `MarkerId`'s shape (`WIRE_SHAPES` takes enums too). A second open root of one dimension in a bundle is refused, and leaving out what the snapshots know keeps every quantity a kept marker names by id. The cross-check test covers `quantities::ALL`.
- The walker reads `unit!` lines as exact_units UNIT-10 and IO-9 write them (EVO-44): the names group after the symbol (`"Ω" (ascii "Ohm", long "ohm", ucum "Ohm", prefixes only [Milli, Kilo])`) into `UnitNamesOwned`, exponents whole or a half (`[s -5/2]`), `rad` and `bit` as exact_units' `Radian` and `Bit` bases, `base` and `base(Other)` (was `counted`, `counted(Other)`, now refused), a base named twice refused. A `base` line is `MarkerDef::Base`. The test against the compiled definitions compares names and checks `Unit::BASE` of every base line.
- The model describes `exact_units::Dim`, which serializes by hand, by the fields and directives of its shape struct `DimWire` under its own name and docs (`WIRE_SHAPES` in `transform/ty.rs`).
- The walker reads `mu0 e` and `g e` on `unit!` and `scale!` lines (exact_units NUM-10), the exponent whole or a half (`mu0 1 / 2`), into `Magnitude`'s `Symbols` (was `Irrational`), so a unit whose scale carries a measured constant (an oersted, `Exact(1 / 1, pow10 -4, mu0 -1)`) is in the model exactly; its wire form gains two exponents (EVO-43).
- The walker builds `exact_units::UnitDef` for each `unit!` line (STD-106, exact_units UNIT-7): its id is the crate as Rust names it (`my_api` for a package `my-api`, as `CARGO_CRATE_NAME` gives it to `unit!`) and the marker's ident, scales and origins get theirs too, and a test compares every walked definition of `exact_units` with the compiled one field by field. A unit and a kind of its own by convention now fit one definition. An `Affine` scale on a `unit!` line is an error pointing to origins (°C is `origins::Celsius`). Two markers named alike in two modules of one crate are refused naming both, and so is a model with two different definitions under one identity. An `origin!` over a unit that isn't a named one (`Per<..>`, `Times<..>`) is refused: declare a unit of that dimension with `unit!`.
- An API root's wire version lives in its crate's `Cargo.toml`, `[package.metadata.wire_weaver] wire = "w2.3"` (EVO-31), as for every other crate: `load` and `load_crate` read it for a bare `#[ww_api_root]`. `#[ww_api_root(wire = ..)]` is the entry point for tests and is refused in a crate that can be published (mark test crates `publish = false`) and when it differs from the `Cargo.toml` one (declaring both the same is allowed). Move `wire = ..` from the attribute into `Cargo.toml`. `internal::WireVersion` is re-exported for the `ww_api_root` macro; `ServerScaffoldConfig`'s scaffold says where the wire version lives, or how to declare it.
- A full client (`client = "std_client"`) sends its API root's wire version in link setup (EVO-25): `ww_codegen!` of a client whose root is a plain `#[ww_trait]` stops with a compile error saying to mark it `#[ww_api_root(wire = "w1.0")]`.
* `#[since]` takes a wire revision, `#[since = "w2.1"]` (EVO-24); a crate version (`#[since = "0.2.0"]`) is refused with a hint naming the new form. `#[ww_api_root(wire = "w2.3")]` is read into `ApiBundle::wire`, by `load` and by `load_crate` (crate snapshots); a malformed one is an error, a bare `#[ww_api_root]` in an inline source gives `None`. `internal::parse_wire_arg` is shared with the `ww_api_root` macro.
- `GenServerConfig` and `GenServerConfigRaw` have an `introspect_compression: IntrospectCompression` field (INT-16): code built with a struct literal adds `introspect_compression: Default::default()` (`None`, as before) or `IntrospectCompression::Lz4`. `ServerScaffoldConfig` has `introspect` and `introspect_compression` (`String`, empty leaves them out): struct literals add both.
- Global trait paths (SRV-53): a server with introspection (`introspect = "no_docs"` or `"with_docs"`) no longer resolves `GlobalFull` or `GlobalCompact` paths itself, it answers them with `TraitNotFound`; `wire_weaver_client` resolves them to absolute paths from the introspection data. A server without introspection finds a `GlobalFull` trait by a 32-bit hash of its crate and name in a `const` table (`ww_client_server::dispatch::global_full_path`) instead of matching the names as strings, and an API with two traits of the same hash is a compile error. `GenServerConfig` and `GenServerConfigRaw` have a `global_paths: GlobalPaths` field: code built with a struct literal adds `global_paths: Default::default()` (`Auto`: `Full` without introspection, `None` with it); `Full`, `Compact` (only `ww_global` ids) and `None` choose explicitly. Same reply bytes as before where a path resolves (TEST-31). TEST-30 on a Cortex-M0+: a server with introspection is 120-156 B smaller; without, one more trait reached by a global path costs 80 B instead of 120 B at `fw-z` sync (114 instead of 131 B at `fw-3`), with no names in flash.
- The local trait (`local_trait = "Name"`, CLT-57) takes `cx: &wire_weaver::CallContext` before the arguments of every function and answers `wire_weaver::call::Error` / `CallError<E>` / `ItemStream<T>` instead of `wire_weaver_client`'s types (SRV-48): an API crate's `local` feature needs `wire_weaver` with `std` and no `wire_weaver_client`. The `Dyn` companion's functions take `<'a>(&'a self, cx: &'a CallContext, ..)`. The client's implementation applies `cx`'s priority and deadline to the request. Local implementations return the API's error as `CallError::Api(e)` (was `Device(e)`).
- `GenServerConfig`, `GenServerConfigRaw`, `GenClientConfig` and `GenClientConfigRaw` have a `crate_paths: CratePaths` field (API-60): code built with a struct literal adds `crate_paths: Default::default()` (every crate named by its own name, as before) or the paths from `load_dep_with_paths`.
- `GenServerConfig`, `GenServerConfigRaw` and `ServerScaffoldConfig` have an `observe_samples: bool` field (SRV-56): code built with a struct literal adds `observe_samples: true`, what it generated before.
- `gen_server_scaffold` takes a third argument, `crate_paths: &CratePaths` (TOOL-32): the root's own module in a crate with several roots (EVO-37), `CratePaths::default()` for a crate with one root, as it printed before. `load_with_hints` returns `(ApiBundleOwned, Vec<UnitHint>, CratePaths)` instead of a two-tuple, for `ww api scaffold` to pass that `CratePaths` on.

### Features

- Generated servers answer `RequestKind::Unknown` (a newer request kind, or one left out with `ww_client_server`'s `multi` / `streams` features) with `OperationNotSupported` at `err_seq::REQUEST_KIND_UNKNOWN`, and a sideband `StreamSideband::Unknown` with `OperationNotSupported` before a plain stream's or sink's sideband handler (SRV-60). A server with `multi_req = true`, a counted or reliable stream or a credit sink calls `ww_client_server::__ww_require_multi!` / `__ww_require_streams!`, so a firmware without the feature gets one error saying which feature to turn on and for which item.
- Transfer curves (STD-112): the walker reads an `impl exact_units::codec::Curve`'s `DEF` into `MarkerDef::Curve` (`markers::curve`): the constants it names put in (a module's `const`s, an inherent `impl Ty`'s as `Ty::N`, `Self::` written out), `Fraction::new`, `::int`, `::ZERO`, `::ONE` and `Fraction`'s `checked_add`/`_sub`/`_mul`/`_div`/`_mul_int`/`_div_int`/`_recip` run with exact_units' own `Fraction`, a module's `const fn` of the shape `match x { Some(v) => v, None => panic!(..) }` read as an unwrap; any other call is refused, naming it. A codec's own `curve: Some(..)` is read the same way, so it may name constants too (STD-111 read only literals). exact_units' `codec::Transfer<Q, C>` is a built-in marker (`MarkerDef::Transfer`), no longer refused where an API uses it; a generic `impl<..> Codec` of another crate still is, with an error that names `Transfer`. `exact_units_definitions_match_the_compiled_consts` checks `Pq`, `Hlg` and `Bt709`. `syn`'s `visit-mut` feature is on.
- Observing levels under resource arrays (API-63). Server: such a level gets `observe_elements` element tables (`GenServerConfig::observe_elements`, default 4) in `ObserveState`, `Observe` on an element's path checks its indices with the arrays' `valid_indices_*` (`BadIndex`) and answers `OperationNotSupported` at `OBSERVE_ARRAY` when all tables observe other elements; `mark_changed_<name>(index_chain)` per element property (also called after a host's write, SRV-57), `element_removed_<array>(index_chain)` ends what is observed of an element and under it, `poll_properties` sends updates on each element's path and a `StreamSideband::Close` for an ended one, `ObserveState::element(level)`. `+batched` properties under an array take no samples yet (API-64). Client: element clients have `observe(cfg)` and `observe_<name>(mode)`.
- `SourceNotes::trait_modules`: the module of every trait a load converted, by crate and trait name, for the evolution checker to tell a `common::Channel` two roots share from a `Channel` each root has (EVO-42). The API model names a trait by crate and name only (types carry their path since API-46). A `SourceNotes { .. }` literal adds `trait_modules` (or `..Default::default()`).
- `batched(time = Tm)` in `#[stream(..)]` and `#[batched(time = Tm)]` next to `stream!` (API-61): a timed batched stream picks its own time point (`ww_si::origins::DeviceMillis<u16>`), any type the API crate can name; it is the second argument of the `Timed` instance in the model's `batch_item_ty`, defaults filled in for a plain `batched`.
- `load`, `load_with_hints`, `load_own_with_paths` and `load_dep_with_paths` keep their result inside a proc macro (EVO-52): the next `#[ww_trait]` or `ww_codegen!` in the same compile (or in rust-analyzer's proc-macro server) asking the same load of the same crate gets it without walking, while every file and directory the walk read has its size and modification time. Parsed source is still never kept across invocations. Outside a proc macro nothing changes. In this workspace's test build 92 of 614 loads are reused; an incremental rebuild of a crate with a server and a client of one API takes 1-3 s less CPU (`io_can` 7.5 → 4.4 s).
- `CrateCache` is `Clone`, `Send` and `Sync`, and sees edits (EVO-50): it keeps each load's bundle and hints with the size and modification time of every file and directory the walk read (manifests, `Cargo.lock`, source files, the directories it looked for a module file or a registry version in), and uses them only while all of them are unchanged. Clones share the bundles on any thread; the parsed source and what a walk learned from it stay on the thread that read them, kept while the cache lives. A repeated `load_crate` of an unchanged `tests/quantities_api` takes 0.2 ms instead of 31 ms, `ww_stdlib/ww_si` 0.1 ms instead of 3.5 ms (release build); a first load costs the same. An edit to a module, a module file added and a manifest's version changed are each seen by the next load.
- `#[moved_from(w2.1, Thermo::self_test)]` on a resource (EVO-40): the walker parses it (a malformed one, one on `reserved!` or two naming one line are an error; one per earlier line makes a chain over several breaks) into `MovedFrom` (crate, trait and name now, wire version, trait and name before), returned in `SourceNotes::moved_from` for the evolution checker; it is not part of the `ww_self` model.
- `[package.metadata.wire_weaver.retired_roots]` (TOOL-33): wire versions of roots whose line left the crate and whose module is kept behind a `retired_*` feature, so the module compiles with the feature on. `api_roots`, snapshots and the checker don't see these as roots.

- `gen_server_scaffold` (`ww api scaffold`) suggests `w0.0` for an API that declares no wire version, with a note on w0, the design line, and on moving to `w1.0` at the first release; an API on w0 gets the same note (EVO-41).
- `publishable(crate_path)`: whether a crate can be published (no `publish = false`), for the checker's w0 warning (EVO-41).
- The walker reads exact_units' `Finite` bound into `MarkerDef::Finite` (NUM-20, STD-104).
- The walker reads an `impl Codec`'s `DEF` into `MarkerDef::Codec` (exact_units LVL-6, STD-109): the shapes without parameters (`MuLaw`, `ALaw`, `PiecewisePower`); a shape with parameters is an error naming the marker until exact_units has a codec of it. The parity test checks `MuLaw` against `Codec::DEF`.
- `CrateCache` (EVO-39): the crates, manifests, modules and Cargo sources a load reads, kept for the next load from the same crate, with `load_crate`, `load_crate_with_hints`, `load_root` and `load_root_with_hints` as methods. The roots of a crate with several, and a crate loaded twice by one check, walk their dependencies' source once: a repeated `load_crate` of `tests/quantities_api` takes 141 ms instead of 316 ms, `tests/thermo_api/w3` 80 ms instead of 198 ms (debug build). The free functions work as before, each with a cache of its own.
- One client for a sub-trait several lines share (CLT-68): `ClientModel::StdSubLevelClient` generates the client of one trait reached by path, its struct named by `client_struct_path` (a plain identifier) and holding the trait's absolute path as a `Vec<UNib32>`, so the lines may reach it at different depths. `GenClientConfig::shared_sub_levels` lists traits (`SharedSubLevel`: crate, modules, trait, client path) whose accessors return such a shared client instead of a client of their own, with a `const` assert that the shared client's `WW_SIGNATURE` is the trait's signature in this line's bundle. `shared_signature` computes it: ww_self's canonical stand-alone form with docs and every `#[since]` cleared, since a shared trait names a revision per line and none on its own; the per-call check still applies each line's `#[since]`. `sub_levels` with a `StdTraitClient` is a compile error. The shared client's structs take `const OBSERVE: bool = true`; a line reaching the trait under a resource array gets `<.., false>`, which has no observe methods, as a level's own client under an array (SRV-18).
- Snapshots per API root (EVO-38): `load_root(crate_path, "wire_v2::Thermo")` (and `load_root_with_hints`) loads one root of a crate with a `[package.metadata.wire_weaver.roots]` table, laid out as `load_crate`'s bundle: one `Trait` item, only what the root reaches, `#[since]` taken on its line and its wire version from the table. `api_roots(crate_path)` lists the table. `load_crate` still refuses such a crate, now pointing at `load_root`.
- Several API roots in one crate (EVO-37): `load`, `load_dep` and `load_with_hints` take `module::Trait` (`"wire_v2::Thermo"`) for a root in a module; a bare name is looked up at the crate root, then in every module, and several roots without a module path are an error listing them. A root's wire version comes from `[package.metadata.wire_weaver.roots]` in `Cargo.toml` (`"wire_v2::Thermo" = "w2.1"`) before the crate-level `wire`. `#[since = "w1.2, w2.1"]` on an item of the root's crate names one revision per line and takes the root line's. Paths may start with `super::`. `CratePaths::trait_module` gives the module of each trait, so generated code names a root's `<TRAIT>_FULL_GID` and its client modules (`multi_root_api_wire_v2_thermo`) through it; two traits of one name in one API are refused. New `load_own_with_paths` for code generated in the API crate itself. `load_crate` refuses a crate with a `roots` table until snapshots are per root (EVO-38).
- A host's write of an observed `get_set` property reaches its observers (SRV-57): the generated server calls `mark_changed_<name>()` after the setter returns `SetResult::Set` (not after an error or `Unimplemented`), as it already did after a `value_on_changed` write, so a setter that forgets it no longer hides the write. A setter that marks it itself still works, a second mark is the same as one. `ww api scaffold`'s setter stub of such a property says so.
- A generated full client has `client_line()` (EVO-28): its crate version, wire version and introspection data as a `wire_weaver_client::ClientLine`, for `ClientConfig::speaks` in a host bundling clients of several wire lines.
- The crate walker reads exact_units' `MaybeNan` bound as `MarkerDef::MaybeNan` (STD-105); its consts test checks `Unitless`, the dimensionless unit of `q!`. `TODO(STD-104)`: `Finite` once exact_units has it (NUM-20).
- Arguments that evolve (EVO-22): the transform reads `#[default = ..]` and `#[flatten]` on method and stream function arguments. A trailing run of `Option`, `Vec` and `String` arguments (also with `MaxLen`) gets `None` / `Default::default()` without an attribute. An explicit `#[default]` followed by an argument without one, `#[flatten]` beside other arguments, on anything but an `Unsized` struct, or together with `#[default]` are errors naming the argument. Codegen puts the defaults on the args struct's fields, so a device reads them when an older client leaves the arguments out, and a `#[flatten]` argument's struct is the args struct itself (`type FooArgs = Config;`), on the server and the client, `no_alloc` and alloc, for methods and stream functions: `fn f(a: u8, b: u16)` and `fn f(#[flatten] c: C)` write the same bytes.
- A generated server has `image_facts()` beside `api_hash()` (SRV-56), for `ww_device::LinkConfig::new`: with `observe_samples = false` it says `no_observe_samples`. Not part of the API hash.
- `observe_samples = false` (SRV-56): a server that takes no samples of its `+batched` properties. No `ObserveBatches`, samplers, outboxes or scratch are generated, `ObserveState` and `poll_properties` are those of an API without `+batched`, and `Samples` mode is refused with `ModeNotSupported`. The API hash, introspection and `Batched::One` bytes don't change. `observe_batch`, `observe_outbox` or `observe_cells` next to it are compile errors. TEST-30 on a Cortex-M0+: 20,336 B less at `fw-z` sync on a level of four properties, 80 B over plain `+observe` properties, see `docs/articles/flash_budget.md#no-samples-no-encoder-srv-56`.
- A crate without an API root declares its wire version in `Cargo.toml`, `[package.metadata.wire_weaver] wire = "w1.2"` (EVO-26), parsed like `#[ww_api_root(wire = ..)]` (a bare `1.2` or a crate version is refused); an API root crate declaring it in both places is refused. Bundles and crate snapshots carry each crate's wire version in `ApiBundle::ext_wire`, a `#[ww_trait]` crate's snapshot its own in `wire`.
- `INib32` recognized as a type name (`INib32` / `inib32`) and as a `#[wire(INib32)]` integer wire type (SW-24), next to `UNib32`: the walker maps it to `NumericBaseType::INib32`, codegen emits `wire_weaver::shrink_wrap::INib32`. `ww_numeric`'s API snapshots refreshed (`just save-snapshots`): `NumericBaseType` and `NumericValue` both gained an appended `INib32` variant, so every snapshot that skips their full version picked up a new signature hash.

### Fixes

- The walker no longer fails on `shrink_wrap`'s crate-level `#![cfg_attr(shrink_wrap_optimize_gate, feature(optimize_attribute))]`: a `cfg_attr` whose attributes are a `feature(..)` gate or a code generation hint (`optimize`, `cold`, `track_caller`, `target_feature`) changes no type, so its predicate needn't be known. `UVlq32Backfill` is a `UVlq32` in the model, as on the wire. `ww api check ww_stdlib/ww_client_server` runs through.
- A sub-level named through a `use` (`use super::common::Channel;` then `ww_impl!(channel: Channel)`) is found, as types always were: the walker followed only a path written out in `ww_impl!` and failed with `Trait .. not found` (EVO-42).
- A lookup of a type or trait through `use` imports ends with "not found" when the imports lead back to a module it was in (a child's `use super::*` and the parent's glob into it, named imports pointing at each other), instead of overflowing the stack (EVO-42). Test `traits_and_types_through_imports`, which also covers a trait renamed by `use a::T as R` and a trait and a type through a glob.
- The crate walker parses a module file only when something looks into it (`LazyAst`): resolving where a type is re-exported from asked every module of a dependency, so a walk of `ww_pwm` parsed all 44 files of exact_units, about 700 of its 850 ms at the proc-macro profile's `opt-level 0`; a module whose file has no `pub use` or `pub extern crate` (found by a whitespace- and comment-tolerant scan) and holds no type asked for is now left unparsed. A file that doesn't parse still fails the load with its own error (`Scratch::walk` reports it before any "type not found" it caused). One `#[ww_trait]` load of `ww_pwm`: 852 to 380 ms for the first walk in a test process at `opt-level 0` (320 to 127 ms at `3`); `cargo build -p ww_pwm` after a touch, four loads, 5.7 to 2.1-2.8 s. Tests `module_parsed_when_needed`, `pub_reexport_spellings`, `reexport_spelled_oddly_is_followed`.
- The crate walker resolves `use super::..` paths (found walking exact_units' `dim/wire.rs`): `super` was taken for a dependency.
- A server whose API has one trait at two places compiles (`ww_impl!(channel: Channel)` under `probe` and `ww_impl!(aux[]: Channel)` on the root): its stream serializer struct (`<Mod>StreamSerializer`) was emitted once per place, "defined multiple times". It is emitted once per depth the trait is at, with the depth in its name (`<Mod>StreamSerializer2`) only when the trait is at more than one.
- Code generated from a dependency under another name (`thermo_w1 = { package = "thermo_api", .. }`) names the API's crate by that name, also when the entry is inherited from `[workspace.dependencies]`: the client's gid paths, `client_version`, the source marker and the server's `API_ID` used the package name, so a host depending on two versions of one API crate didn't compile (EVO-28). `CratePaths::find` takes the dependency key the API was loaded from.
- A `use_async = true` server with introspection off (`introspect` not given or `"disabled"`) whose levels all have sync handlers (`handler_model = "_=sync"`) compiles: its root level is `async fn` (the `Introspect` arm answers with a `Close` event) but `process_request_bytes` didn't await it ("expected future, found `WrAction`").
- The crate walker finds a git or registry dependency that the workspace `[patch]`es to a path (`[patch."https://github.com/vhrdtech/wire_weaver"] shrink_wrap = { path = .. }`) instead of failing with "has no source": `exact_units` takes `shrink_wrap` by git, and wire_weaver builds it with its own.
- The crate walker shares a module's parsed source between the contexts it hands out instead of copying it for every type found there: a module with hundreds of `unit!` markers (`exact_units`' customary units) was walked in quadratic time, a snapshot test loading `ww_si` and `exact_units` took 1 s instead of 0.7 s.
- The crate walker resolves each module's `pub use` leaves once and asks each module once per name when it looks for a type's public name, instead of following every chain of glob re-exports anew (217k lookups to walk `exact_units`, ~400 per type), and works out a manifest's package version once instead of copying its whole `[package]` table each time: walking `exact_units` into a snapshot takes 0.25 s instead of 1 s, the snapshot tests that load it (`skipped_type_signature_matches_its_crate_snapshot` and two more) ran into the 3 s test limit under load.
- `gen_server_scaffold`'s printed `ww_codegen!` call and its own header and section comments name a root in a crate with several roots (EVO-37) by its module path (`multi_root_api :: wire_v2 :: Thermo`), not a bare trait name that doesn't compile there; the wire-version note points at `[package.metadata.wire_weaver.roots]` for such a root, not the crate-level `wire` (TOOL-32).

- Snapshots follow glob re-exports of a module (`mod thermal { .. } pub use thermal::*;`), after every other item so existing snapshots keep their order: `exact_units`' origins were missing from its snapshot.
- The crate walker and snapshots read `self` in a `use` group (`use ww_si::units::{self, Second}`, `{self as u}`) as an import of the module itself: `units::Volt` after such an import failed with "units: Dependency not found".
- An API snapshot also takes in the types of a module a crate re-exports (`pub use fixed::prefix`) and types re-exported through a private module (`pub use fixed::Range` with `pub use bounds::Range` in `fixed`): the `exact_units` snapshot had no scale markers (`prefix::Milli`, `Pow10`, `Rational`, `FullScale`) and no bounds (`Range`, `Unbounded`), so devices sent their definitions.
- The crate walker follows modules brought in by `use` (`pub use fixed::prefix`, `use ww_si::units`, `use ww_si as si`), and generated code names a type in such a module by the re-export when its own modules are private (API-46): `ww_si::prefix::Milli` failed with "Module prefix not found", then "not reachable from other crates".
- A type named `Range` or `RangeInclusive` that is defined in or imported from a user crate (`ww_si::Range<1, 5000>`, a bound marker) is read as that type, not as `core::ops::Range`: before, `Fixed<.., Range<1, 5000>>` failed with "expected Range<T>, got GenericArgument::Const". Imported from `core`, `std` or `alloc`, or not imported at all, it stays the range.
- Generated client methods and stream functions with arguments take `&self` instead of `&mut self` (CLT-48): nothing in them needs it, and it kept two calls with arguments on the same client out of one `MultiCall` tuple (`(client.add(1, 2), client.add(3, 4)).multi_call()` didn't compile). Callers holding the client as `let mut` only for these calls get an `unused_mut` warning.
- `no_alloc = false` servers compile and work (API-21): their handlers take and give owned types (`Vec`, `String`, `..Owned`; a method's return, a property's value and write error, a sink's item, a stream function's result, stream items, deferred returns), the arguments structs are read with `des_shrink_wrap_owned`, owned values are written into the reply buffer with shrink_wrap's `BufWriter::ser_owned` / `write_owned` (the same bytes a `no_alloc` server sends, checked by running the `methods`, `properties` and `streams` test suites against both), and observed properties with an owned type go through `OwnedSer`; the `<Trait>Update` of such a level is `<Trait>UpdateOwned`. Before, they failed to compile (args structs without `des_shrink_wrap`, a missing `RefVec` import, a deferred `<method>_ser_return_event` typed `Vec<u8>`, borrowed return types). `ww api scaffold --alloc` prints the owned handler signatures. See `docs/transport/hub.md#servers-on-std-no_alloc-false`.

### Features

- Compressed introspection data (INT-16): with `IntrospectCompression::Lz4` the server's `WW_SELF_BYTES` are compressed at build time (`ww_self::compressed`) and sent as the plain bytes are, so the option costs no code. `API_HASH_NO_DOCS` / `API_HASH_WITH_DOCS` stay the hashes of the uncompressed bundle. `WW_SELF_BYTES` is a `pub const` of the generated module now (it was local to the `Introspect` arm), next to the hashes; the device stores it once as before. `IntrospectCompression::parse` reads the `ww_codegen!` argument. The scaffold prints `introspect` and `introspect_compression` into its `ww_codegen!` call when set.
- The generated dispatcher writes errors where they happen (SRV-52): a level takes `d: &ww_client_server::dispatch::Dispatch<'_, MULTI>` instead of `path`, `request` and `in_multi`, and returns `WrAction` instead of `Result<WrAction, Error>`; every error site calls the cold `dispatch::err`, which rewinds the writer to the reply's start and writes the error there, and the root fills in the event kind's nibble at the reply's start. All servers, `no_alloc = false` too. Same reply bytes (TEST-31), same handler signatures. TEST-30 on a Cortex-M0+: the 8-resource server 316-600 B smaller than with SRV-51 alone; instructions per request at `opt-level = "z"` 6-8 % below where they were before SRV-51, error paths +0.5 %; the `use_async` request future 16 B larger (528 B).
- A `no_alloc` server's dispatcher arms keep only what differs per resource (SRV-51): decode the arguments or the value (`ww_client_server::dispatch::des`), call the handler, and hand its whole result to a shared reply path (`reply_call`, `reply_get`, `reply_set`, `reply_value`, `reply_ok`, `reply_open_plain`, `reply_opened`, `reply_sideband`); every error site of a level goes through the cold `dispatch::err` / `dispatch::error`. A `value_on_changed` property has no getter or setter result to match, its read is one `reply_value` of the field. The reply bytes are unchanged (TEST-31) and so are the handler signatures; `no_alloc = false` servers keep the inline arms (their growable replies, CLT-55). On a Cortex-M0+ (TEST-30, `just flash-budget`) one more resource costs 86 B instead of 238 B at `opt-level = "z"` (mean of the four kinds with shared types), 94 B instead of 210 B at 3; a call with types of its own 96 B instead of 300 B. The floor of a one-method server is 270-590 B larger (the shared paths), so a server with more than a few resources is smaller. Instructions per request (`just dispatch-budget`, Cortex-M3 under QEMU) went up: at `z` 2-4 % on most answers, 12-14 % on a call with arguments and a stream close, 14-15 % on error paths; at 3 within 3 % except a call with arguments under `use_async` (+16 %) and error paths (5-20 %). Nearly all of it is `memcpy` of the levels' 16-20 B `Result` (compiler_builtins' byte loop), which SRV-52 removes. A resource whose type differs from every other's only in a const parameter costs more: a `MaxLen<&str, N>` property with a different `N` each 236 → 309 B at `z`, 324 → 526 B at 3 (one copy of the shared paths per type; SRV-55). Requires `ww_client_server` with the `dispatch` module.

- `no_alloc = false` servers reply past their scratch buffer (CLT-55): a method's return, a property read and `<method>_send_return` are serialized into a growable buffer and sent from there when longer than `scratch` (`event_scratch` for a deferred return), up to the link's message limit. A reply the sink refuses is answered with `ResponseSerFailed` at `err_seq::REPLY_OVER_LIMIT`, so the call fails at once. An item of a multi request stays in `scratch`. Bytes on the wire don't change. See `docs/api/large_messages.md`.
- Generated servers never serialize a whole `Event` (SRV-54): deferred replies, introspection and stream sidebands are written in place through `ww_client_server::util`, so a firmware that neither observes nor streams links neither the `Series` codec nor the `StreamHead` writer. On a Cortex-M0+ a one-method server went from 26.3 KB to 14.5 KB at `opt-level = "z"` and from 40.9 KB to 20.1 KB at `3` (`docs/articles/flash_budget.md`).
- A server without `+observe` properties answers every `Observe` request with `BadPath` at `err_seq::OBSERVE_PATH`, whatever the path, instead of walking it as a call (an error that depended on the path). An observing server decodes the request's body in its observe arm: a malformed body is `ArgsDesFailed` at `OBSERVE_MALFORMED` instead of a request that doesn't decode (SRV-54).
- `codegen::local_trait::gen_local_trait` and `gen_local_trait_client_impl` (CLT-57): the API's root level as an async Rust trait (`impl Future + Send` functions with owned types, every result a `Result`), its `<Name>Dyn` companion with boxed futures and its implementation for `Box`/`Arc<dyn <Name>Dyn>`, and the trait implemented on a generated std client; items it can't express yet are listed in the trait's docs. `CratePaths::insert` names a crate by another path (`crate` for code generated in the API crate itself).
- The walker parses each source file once per thread while its size and modification time stay the same: a process that walks several crates or versions (`ww api check`, the evolution tests) no longer parses the same ww_si and exact_units files on every walk (a fixture load 0.3 s → 0.1 s). Not inside a proc macro, whose syntax trees hold spans valid for one invocation only.
- `dependency_dir(crate_path, dep_name)`: the directory of a dependency as Cargo builds it (path, git or registry source), for saving the snapshot of a crate kept in another repository (`exact_units`, STD-61).
- A field `#[wire(W)]` with a user type `W` (shrink_wrap DER-23) is `series_opaque` in the API model, as the derive writes it in a `Series` (an opaque run of `W`'s bytes, `series::WiredOpaque`); the integer wire types of DER-19 stay columns. Test `user_wire_fields_are_series_opaque`.
- The crate walker notes a plain integer struct/enum field, trait method argument or `property!`/`stream!`/`sink!`/`ww_impl!` item whose name ends in a known unit suffix (`_us`, `_ms`, `_ns`, `_s`, `_hz`, `_khz`, `_ppb`, `_ppm`, `_bytes`, `_bits`, `_kib`), with the `exact_units::Fixed<U, P, T>` it could become instead (TOOL-22): new `UnitHint` (`item`, `ty`, `suggestion`, `renamed`), `load_with_hints` and `load_crate_with_hints` return the hints found alongside the bundle, `load` and `load_crate` unchanged. Silenced per item with `#[no_unit_hint]` (bare on a field, bare or naming arguments `#[no_unit_hint(a, b)]` on a method, bare on a resource macro item); `shrink_wrap_derive` now strips `#[no_unit_hint]` off fields without warning.
- The walker puts the definition of every `origin!` into the model (`MarkerDef::Origin`, INT-13): its unit, reference and modulus resolved through their own definitions, `offset` and `step` read from `Offset::ZERO` / `int` / `ratio` / `decimal` and `Magnitude::ONE` / `ratio` / `pow10` with integer literals (anything else is an error naming the origin), an origin `above` another written out whole with the offsets added; `exact_units::origins::Angle<U>` is `MarkerDef::Angle`. A hand-written `impl Origin` with `const OFFSET` is an error naming the marker, as for units and scales. The parity test checks every `exact_units` origin against its compiled `Origin::DEF`.
- The crate walker reads `exact_units::origin!` invocations as the origin marker they declare (STD-64), so `Point<Celsius, ..>` and an API's own origins convert like other markers.
- The walker puts each marker's definition into the API model (`ItemStructExtra::marker`, INT-13): a `unit!` / `scale!` line becomes a `UnitDef` / `ScaleDef` (a counted base named by the declaring crate and the marker), and `exact_units`' generic markers (`Per`, `Times`, `Sqrt`, `Pow10`, `Pow2`, `Rational`, `FullScale`, `FullScaleMax`) and bounds (`Unbounded`, `Range`, `RangeU64`, `RangeDec`) their own variant. A test checks every `exact_units` marker against its compiled consts. A unit with an `Affine` scale (`DegreeCelsius`) has no definition yet (STD-74). A marker with a hand-written `impl Unit` (with `const DIM`) or `impl FixedScale` (with `const SCALE`) next to it is an error naming it when an API uses it: clients couldn't know it, declare it with `unit!` / `scale!`.
- The walker knows `exact_units`' `prefix::Product<A, B>` and `prefix::Quotient<A, B>` (STD-83) as generic markers (`MarkerDef::Product` / `Quotient`) instead of failing on their hand-written `impl FixedScale`, so an API field `Fixed<Watt, Product<Milli, Milli>, i32>` walks, snapshots and introspects; a client computes its scale from the model as rustc does from the types (test in `tests/quantities`). `exact_units`' snapshot saved again.
- A `unit!` line's dimension can be `counted(Base)` next to bare `counted` (STD-99, LVL-3): the same counted base as another marker's (`exact_units`' `Decibel` shares `Neper`'s), so the two convert by scale alone; and its `Exact(..)` magnitude can carry `ln2 e` / `ln10 e` next to `pow10`/`pow2`/`pi` (`Decibel`'s `Exact(1 / 20, ln10 1)`, the dB in Np). Both were already in the `unit!`/`scale!` macros (STD-95); the walker refused them until now. `exact_units`' dependency moved to its level-rates main: `Neper`, `Decibel`, `NeperLoss`, `DecibelLoss`, `Absorbance`, `OpticalDepth`, `DampingRatio`, `QualityFactor`, `Metres100`, `Kilometre`, `Feet100`, `CentimetreMegahertz` reach the `ww_si` snapshot and every dependent crate's `Quantity`/`Prefix`/`SIExpr` signatures through the existing `units` re-export. `exact_units::units::Phase<A>` (a phase angle, hand-written like `Per`/`Times`) is a `BUILT_IN` marker too (STD-100, found on the way: it had none, so any crate reaching it refused to walk). Snapshots saved again.
- The walker reads `kind "<name>"` after the dimension of a `unit!` line (STD-68) into the model as a `MarkerDef::KindUnit`; a test checks it against the `KIND` rustc compiled for each of `exact_units`' units. A unit by convention with a kind of its own is refused for now.
- The walker reads `conventional("<source>", <year>)` after the scale of a `unit!` line (STD-72) into the model as a `MarkerDef::ConventionalUnit` (a `Unit` with its source); the parity test checks it against each compiled unit's `Provenance`, the `customary` units included (dev-dependency feature).
- The crate walker reads `exact_units::unit!` / `scale!` invocations (also through a re-export, `ww_si::unit!`) as the marker structs they declare (INT-13), so the snapshot of `exact_units` and APIs using a user's own markers keep finding them; a line the macro wouldn't accept is an error.
- The crate walker reads `#[wire(W)]` and `#[cfg_attr(pred, wire(W))]` on struct and enum variant fields (DER-19): the API model (`ww_self`) has the wire type `W` as the field's type, so the dynamic client, Python and C read and write such fields as they do a field of type `W`.
- The crate walker reads `#[cfg_attr(pred, ..)]` as rustc does, with the features Cargo builds each walked crate with (API-60): what its dependents ask for in `[dependencies]` entries, `[workspace.dependencies]` plus the member's own, and `dep/feature` / `dep?/feature` in their `[features]`, its default features unless `default-features = false`, and what those enable, unified across dependents (a crate reached first with fewer features is read again with the union). So a crate with `shrink_wrap` optional (`#[cfg_attr(feature = "shrink_wrap", derive_shrink_wrap(..))]`, `exact_units`) is walked with the feature its API crate turns on; `ww api save` (`snapshot::load_crate`) reads a crate with all features. On fields and variants a `cfg_attr` of the derive's own attributes (`default`, `wire`, `flag`, ..) is read as holding, as the derive does. `#[cfg(..)]` on items stays unevaluated. Tests in `transform::cfg` and `transform::crate_walker`, `tests/standalone`.
- Generated code names the types and traits of a crate the generating crate doesn't depend on through a crate that re-exports it (API-60): `load_dep_with_paths` returns, next to the bundle, `CratePaths` (found from the generating crate's dependencies and their root `pub use dep;` / `pub use dep as name;` / `pub extern crate dep;`, transitively), and codegen names e.g. `exact_units::units::Second` as `ww_si::exact_units::units::Second` in a crate that depends on `ww_si` only. The API model keeps naming the defining crate. A crate that isn't a ww API crate (no `wire_weaver`, no `#[ww_trait]`, `shrink_wrap` as a plain dependency) is walked and snapshotted like any other (`tests/standalone_units`).
- The crate walker follows `use` items for the leading segments of a path (API-60): `pub use units_core as units;` then `units::scale::Milli`, or `use dep::units;` then `units::Second`; before, such a path was looked up as a dependency named `units` and failed.

- `#[derive_shrink_wrap(transparent)]` structs are read into the API model (DER-18): `ww_self::ItemStruct::transparent` set, `size` recorded as `UnsizedFinalStructure` (what a reader without the flag takes it for, the same bytes inside a parent), `PhantomData` and `()` fields left out, so exactly the one field remains; zero or more than one other field is an error naming the type.
- Enums in the API model record their catch-all (EVO-10, `ww_self::ItemEnum::future_version`): the written `#[future_version]` variant, else `Unknown` or `future_version = <Name>` for an `Unsized` enum with a free discriminant and without `no_future_version`, else `FutureVersion::Off`.
- A `#[cfg_attr(pred, future_version)]` variant is read as the enum's catch-all too (DER-25, `exact_units::Prefix::Unknown`), and stays out of the API model like a written `#[future_version]` one.
- The crate walker follows git and crates.io dependencies (API-14): `#[ww_api_root]`, `#[ww_trait]`, `ww_codegen!`, `load` and `load_dep` no longer panic with "not yet implemented" on `{ git = ".." }`, `"version"` or `{ version = ".." }` dependencies (also from `[workspace.dependencies]`, and with `package = ".."` renames). The exact package comes from the nearest `Cargo.lock` above the crate being built, its source from Cargo's copy under `CARGO_HOME` (`git/checkouts/<repo>-*/<rev>/`, the member found by package name anywhere in the repository; `registry/src/*/<name>-<version>/`); a missing lock or source is an error that says to run `cargo fetch`. In a crate Cargo fetched itself (a published API crate's own `#[ww_trait]`, a docs.rs build), crates.io dependencies are read at the newest matching version Cargo has. See `docs/api/traits.md#reusing-traits-from-other-crates`.
- `#[claim(exclusive | shared | observe)]`, `#[shares(pins = "..", peripherals = "..", index = N)]` and `#[label("..")]` (SRV-34) are read into `ww_self::Meta` of items and trait definitions: pin ranges (`PA0-PA15`) expanded; `#[claim]` only on a `ww_impl!` or trait definition, `#[shares]` only on a `ww_impl!` (`index` only on an array), several labels only on an array; anything else is an error naming the item. See `docs/api/metadata.md`.
- Compressed counted streams (API-55): generated server code opens, resumes, closes and reads a (not batched) counted stream through `ww_stream::codec::CountedState` and answers the codec it took in `StreamOpened`, so `stream_<name>()` may return a `ww_stream::codec::Compressed` as well as a `Counted`; the scaffold names it.
- Servers serve `PathKind::GlobalCompact` (API-20) like `GlobalFull`: the trait is found by its `ww_global` id wherever it sits in the API tree (not under a resource array), its crate version is checked for protocol compatibility from the `CompactVersion`, `ErrorKind::TraitNotFound` otherwise (unknown id, crate id, incompatible version). Levels get their registry id in `ApiLevel::compact_id`, looked up by crate and trait name.
- `#[optional]` / `#[optional(group)]` on a whole `ww_impl!` (API-54), left out with `omit = [..]` / `omit_if(<cfg>) = [..]` like other optional items: the server generates no dispatch below it (cfg-gated for `omit_if`) and calls none of its handlers, its `const` items are left out of the `<Root>Consts` trait (or cfg-gated), `poll_streams` doesn't send its streams, and the device's model lists the trait in the omitted items of the level holding it, so clients fail every call below it locally. `ww api scaffold` notes an optional trait in its section and `--omit` leaves the whole section out. See `docs/api/optional_items.md#optional-traits`.
- The generated client has `<sink>_resume(cursor)` (`_resume_blocking`) for credit sinks (API-34): the sink with the position where the device is, to continue a session after a restart of the host program.

- `ObserveSignal` (SRV-25), generated for an API with `+observe` properties: a `static` any task or interrupt marks a property changed through (`SIGNAL.mark_changed_<name>()`, a bit and a wake) or wakes the server task with (`wake()`, `wait()`, `as_wake()` from `ww_stream::wake::Signal`); `ObserveState::take_changes(&signal)` moves the changes into the tables.
- Event-driven observe (SRV-25): `ObserveState::next_wake(now_us)`, when `poll_properties` next has something to do (a property due, a bucket refilled for what a level held back, a batch sealed or as old as allowed), `None` while nothing comes due without a change, so the server task sleeps until then instead of polling every millisecond. `ObserveState::with_signal(&'static ObserveSignal)`: `poll_properties` and `next_wake` take the changes it carries. `<Level>Sampler::with_wake` and `<Level>Writer::with_wake` (`ObserveSignal::as_wake()`) wake the server task when a batch gets its first row or is full/sealed. A missed count waiting alone for budget holds the level until its bucket has the bytes.
- `ww api scaffold` prints a `static OBSERVE: api_impl::ObserveSignal` for an API with `+observe` properties (SRV-25).
- Generated `poll_properties` is one loop over the trait levels on `ww_stream::observe`'s shared algorithm (SRV-24): per level only its `LevelDesc` and path (in `const` tables) and the batch encoding of `+batched` levels, per property a `size` and a `write` arm, and its async getter awaited before the update is put together (a value without a size bound read once for measuring and writing, a sync getter's still twice); the update is sent from one place. `ObserveState::level(n)`, `oldest_batch(n)` and `remove_oldest_batch(n)` reach a level's table and outbox by its number. Donguru: −5.8 KiB flash at `opt-level = 3`, −5.0 KiB at `z` (see ww_stream).
- Sync handlers in an async server (SRV-21): `GenServerConfig::handler_model` / `ww_codegen!(.., handler_model = "..")` (`HandlerModel`, `HandlerKind`) says per item whether its handlers are `async fn` or plain `fn` (regex over the dotted item path, `_` the default, `use_async` without one). Sync handlers are called without `.await`, from `poll_properties` too, and a trait level whose items are all sync gets a plain `fn` dispatcher; every call goes through `wire_weaver::handler::sync` / `r#async`, so a handler of the other kind is a compile error. Patterns that match no item, and `async` in a blocking server, are compile errors. `ServerScaffoldConfig::handler_model` scaffolds `fn` / `async fn` to match.

- Generated `poll_properties` and `observe_request` use the shared observe table code (SRV-23): `ObserveState`'s tables are `ObserveTable<[Slot; N]>`, each level's `LevelDesc` a `'static` const of slices, and the levels without observable properties answer `Observe` through one `ww_stream::observe::refuse_all` path instead of one arm with a throwaway `ObserveTable::<0>` each.
- A cheaper observe poll (API-52): a cells level's `<Trait>Row` implements `LevelRowCells::copy_columns`, so `poll_properties` copies only the time and the observed columns out of the ring; the generated plan and update writing look a batch's columns up with `LevelBatch::column_after`, one walk over them per update instead of one per property. With ww_stream's outbox changes the FOC poll that encodes a batch takes half the instructions (Cortex-M4F, opt 3), the same bytes.

- `ObserveBatches::init(slot, policy, ..)` (API-39) builds the batches in place, in a `static` (`ObserveBatches::init(CELL.uninit(), DEFAULT_POLICY)` with a `static_cell::StaticCell`): the stores of every level and a cells level's staging store are written where they stay, never on the stack. `ObserveBatches::new` went through by-value stores, a 31.6 KB stack frame for the 21-property FOC level of the motor demo on a Cortex-M4F at `opt-level = 3` (35 KB at `z`, which also has an 8.3 KB frame for the row store alone); `new` goes through `init`. `ObserveState::init(slot, limits, batches)` does the same for the state (its tables and outboxes, an outbox being `observe_outbox` bytes per level), so a firmware sets observe up in its statics with 8 B of stack at `opt-level = 3`, 72 B at `z`; the bench's frame left (7.4 KB) is its own message buffers. `ObserveBatchSource` for `&mut B`, so an `ObserveState` can borrow batches kept in a `static`. The generated `<Trait>Samples` / `<Trait>Row` stores have `init_store`, and their `set` is `#[inline(always)]`: `<Level>Sampler::sample` at `opt-level = "z"` takes 412 cycles on an STM32H725 instead of 1398 (FOC level, 21 properties).

### Breaking

- Generated server code passes the request's priority to handlers (`Context::with_priority`, CLT-50), to the items of a multi request, and to deferred replies: `<method>_send_return(out, reply_to, ..)` (and `_blocking`) takes the `ReplyTo` from `cx.reply_to()` instead of `seq`, so a reply to an urgent request goes out at once (SRV-42). Firmware passes `reply_to` where it passed `reply_to.seq`.
- Generated `<name>_send` / `<name>_send_blocking` of a counted stream take `stream: &mut impl ww_stream::codec::CountedState` (was `&mut ww_stream::tx::Counted`, which still fits) and need `ww_stream` 0.5 with `codec`. Code that reads `StreamOpen` in a hand-written dispatcher matches the new `codecs` field (API-55).
- Credit sinks on the stream protocol (API-34): generated server code opens a sink with `RequestKind::StreamOpen` and the host's session (`SinkCredit::open(cursor)`, answered with `StreamOpened` and its buffer, then an `Ack` with the grant; a new session calls `sideband_<name>` with `Open` first, a resume doesn't), takes `SinkWrite` / `SinkWriteUnits`, answers `Query` and sends `Ack` / `Resend` / `Close`, and a read on the sink returns its `StreamStatus`. `credit_<name>()` returns a `ww_stream::sink::SinkCredit` (was `ww_client_server::credit::SinkCredit`): a firmware crate with a credit sink depends on `ww_stream` (as for counted and reliable streams), change the type and replace `take_credit()` by `take_ack()`. `ww api scaffold` prints the new type. The generated client has `<sink>_status()` for credit sinks.

- Generated servers number their error sites the `ww_client_server::err_seq` way (SRV-22): the same step of every item, every level and request site has a fixed number, instead of one counter across the server. Hosts that decoded an `err_seq` against a build's own numbering read it from `err_seq` now; the wire format is unchanged. Donguru: -1.5 KiB flash at `z`, -1.7 KiB at 3, the error arms are shared code.
- `GenServerConfig`, `GenServerConfigRaw` and `ServerScaffoldConfig` have a `handler_model` field (SRV-21): code building them literally adds `handler_model: HandlerModel::default()` (`String::new()` for the scaffold), which keeps every handler as `use_async` says.
- `ServerScaffoldConfig` has an `observe_cells` field (API-50): code building it literally adds
  `observe_cells: vec![]`.

* `Delta<'i, T>`, `DeltaOfDelta<'i, T>`, `XorFloat<'i, T>` (and `..Owned`) are no longer built-in API types (removed
  from shrink_wrap): use `Series<'i, T>`, which codegen already maps to `ww_self::Type::Series`.
- Generated std clients of APIs with `+observe+batched` properties (API-39): their slots in `<Trait>Update` are
  `BatchedOwned<T>`, `<Trait>Latest` keeps the last sample, `<Trait>Observe::samples(max_age)` observes every
  sample of each batched property of the level, `observe_<name>` yields one value per sample, its time from the
  update's `sample_times` (API-49). `LevelUpdate::update_latest` takes the update's `sample_times`.

- Batched observe on the server (API-39): an API with `+observe+batched` properties gets `ObserveState<B =
  ObserveBatches>` (`new(limits, batches)`, one `Outbox` per level with such properties), `ObserveBatches`
  (`new(policy)`, `split()` into `ObserveSamplers` and `ObserveBatchConsumers` for samplers in an interrupt or
  another thread, `samplers()` to sample from the polling task), a `<Level>Sampler` per level
  (`sample(t, <Trait>Samples { .. })`, O(1), `is_sampling()`), a `<Trait>Row` per level (the time and the values
  of one sample, kept in one batcher per level: one gate, one time column per update, API-49), the
  `ObserveBatchSource` trait, and
  `OBSERVE_BATCH` / `OBSERVE_OUTBOX` (codegen arguments `observe_batch = N`, default 32, and `observe_outbox =
  N`, default 4096). `poll_properties` of such an API takes a `scratch: &mut ww_stream::batch::Scratch<SB>`: it
  encodes sealed batches into the outboxes (the scratch holds one column: the biggest of `Second` and the batched
  property types, `OBSERVE_BATCH` of them), then sends updates while batches wait (up to `MAX_UPDATES_PER_POLL` per
  level), each batch whole with its times as the event's `sample_times`, with no head `t` when an update carries
  only batches. Batched slots of the
  `<Trait>Update` types are `Batched<'i, T>` (`BatchedOwned<T>`). The scaffold writes `observe_batch` and says how
  to build the state. APIs without `+batched` properties keep their code.

- `property!(ro+observe+batched ..)` / `rw+observe+batched` (API-39): `+batched` after `+observe` (alone it is a
  parse error saying so) sets ww_self's `ApiItemKind::Property::batched` to `Batching::SharedClock` (API-49), so
  API hashes change.
- Introspection data changes (API-46): each struct and enum carries its module path (ww_self `ItemStruct::path`),
  so API hashes change and devices and hosts are rebuilt together; snapshots (`ww api save`) take
  `#[derive_shrink_wrap]` types and unit marker structs (`pub struct Volt;`) from `pub mod`s too, and know each by
  its path and name (`units::Volt` and a root `Volt` are two definitions). A type no other crate can reach is an
  error naming it, and one re-exported under another name (`pub use inner::Inner as Renamed`) is named `Renamed`.
- **Breaking:** generated credit-sink servers drop a write whose position is 2^28 or more
  (`CreditVerdict::Invalid`, API-42); positions wrap on the wire, see `ww_client_server`.

- Generated std clients (CLT-28): `observe_<name>()` of a `+observe` property is the observe request now,
  `observe_<name>(mode)` returns a `PreparedObserve` (`.subscribe().await` gives an `Observer`) instead of a `Stream`
  of stream data; properties without `+observe` keep the old `observe_<name>()`. The modules of the generated levels
  (`<api crate>_<trait>`) are `pub`, so their observe types can be named.

### Fixes

- `omit_if` on an optional `const` item dropped it from the `<Root>Consts` trait in every build, so the build that keeps it didn't compile; it is cfg-gated now (API-16).
- `poll_streams` called the state handlers (`stream_<name>()`) of reliable and batched streams left out with `omit` / `omit_if`; it skips them now, one `poll_streams` per combination of `omit_if` conditions with the same signature (API-16).
- Generated `ObserveState::next_wake` returns `None` at once while nothing is observed (SRV-25), new `ObserveState::is_active()`: it walked every level and the batched levels' outboxes on each wake of the server task, which made small USB requests to Donguru 17 % slower (FW-40: 64 B host to device 301 instead of 361 kB/s).
- `ObserveState::reset()` (the link went down) drops the rows taken before it (API-39, API-50): rows waiting in a sampler's batch or in a cells level's ring went to the next host that observed the level in `Samples` mode, stamped with their old times (seen on Donguru: 18 rows 88 s old at the start of a `dg power watch --samples`). Test `reset_drops_waiting_rows` in `tests/observe_batched`.

- `ww_codegen!` in test code finds an API crate that is only a dev-dependency (e.g. a test server in a binary crate's tests): the crate walker looked in `[dependencies]` alone and failed with `Dependency not found`.
- `fixed_layout` types (SW-44) can be used in an API: the crate walker rejected the directive (`unsupported
  directive 'fixed_layout'`), so `load` and `ww_codegen!` failed on any API using such a type. It now makes a struct
  without a size assumption `sized` (`self_describing` with an `Option` / `Result` last), as the derive does, so a
  nested one is written without a size. A `head_tail` type (SW-46) in an API is an error saying it has no
  ShrinkWrap serdes. Found by the conformance matrix (TEST-23).
- Generated `poll_properties` sends a pending `missed` count in an update with no properties when nothing else is
  due (API-39): before, samples lost after the last batch of a burst were never reported.

- Drop the unused `console` and `relative-path` dependencies (cargo-machete).
- `load`, `load_dep` and the codegen macros parse each module file of a walked crate once instead of on every path
  through it (`ww_si`'s `unit.rs` was parsed over a hundred times per API): loading an API with `ww_si` quantities
  takes ~50 ms instead of ~700 ms in debug, `ww_codegen!` and the snapshot checks get faster too.
- An `#[optional(group)]` named like an item of the same trait (group `format`, method `format`) is a compile error
  naming both, instead of `omit` silently dropping only the item.
- Snapshots (`ww api save`) take generic marker structs too: a public struct whose fields are all `PhantomData`
  (`ww_si::units::Per<A, B>`), like a unit struct, so a `Quantity<Per<..>>` in an API is skipped as known (STD-38).
- In a path type with arguments (`units_lib::Quantity<units_lib::units::Volt>`) the arguments are converted where
  they are written, not in the crate the path leads to ("Dependency not found" before) (API-46).
- The walker parses each crate once per load (its crate cache was never filled), `snapshots_are_up_to_date` takes
  4 s instead of 11 s.
- Deferred return helpers (`<method>_send_return`, `_send_return_blocking`, `_ser_return_event`) are generated for
  deferred methods on nested trait levels too (SRV-20), named with the trait item prefix like the handler
  (`plug_vbus_cycle_send_return`); `method_model` patterns and the scaffold's deferred hint match the prefixed name.

### Features

- Observe cells (API-50): `ww_codegen!(.., observe_cells = "root_foc, ..")` puts the named levels on a ring of
  atomics instead of `<Level>Sampler::sample`. Per level `<Level>Cells<R>` (`const fn new`, for a `static`, or an
  `Arc` with `CellsReader::shared`), `writer()` handing out the one `<Level>Writer` with a setter per `+batched`
  property (relaxed stores into the row, where the value is computed) and `commit(t)`, and `reader()` for
  `ObserveBatches::new(policy, ..)`, which then is `ObserveBatches<'c>`. `poll_properties` drains the ring into one
  staging batch and sends it through the same outbox: the wire is the same as the sampler's (tested byte for byte,
  and every `tests/observe_batched` scenario runs on both). Rows lapped by the writer count as `missed`. Other
  levels keep their samplers; a name that isn't a level with `+batched` properties is a compile error listing them.
  `ww api scaffold --observe-cells` (`ServerScaffoldConfig::observe_cells`) writes the statics and the wiring.
  The setters are `#[inline(always)]`: a row of the motor demo's 21 FOC values takes 357 cycles on an STM32H725 at
  `opt-level = "z"` against 1400 through the sampler (342 against 423 at `opt-level = 3`), see
  `docs/api/batching.md`.

- Batched streams (API-41): `#[stream(T, delivery, batched)]` / `batched(untimed)` and `#[batched]` /
  `#[batched(untimed)]` next to `stream!`, for plain, counted and reliable streams. Generated servers keep their
  state in a `ww_stream::batch::Batched` (`stream_<name>()` returns it), grant the host's `max_age_us` on open and
  resume, and `poll_streams` (now also for blocking servers with batched counted or plain streams) seals batches by
  age, encodes each once and sends counted and plain ones right away, reliable ones through the store; it takes a
  `ww_stream::batch::Scratch` when the API has batched streams. `stream_data_ser().<name>_push(to, value, t)` and
  `<name>_push_many(to, t0, dt, values)` are O(1) per item and never encode (an interrupt may call them);
  `_push_many` stamps item `i` with `t0 + i * dt`, exact in `t0`'s prefix and number type and wrapping like the
  device clock (`ww_si::Quantity::steps`), and returns `None`, pushing nothing, when `dt` is not a whole number of
  `t0`'s prefix (it took `(t, value)` pairs before). The scaffold writes
  `Batched<.., 32>` states. Generated clients unpack batches into items. A batched item type that borrows is a
  compile error. A batched timed stream's model item gets `batch_item_ty` (the `Timed<T>` instance, for a dynamic
  decoder): resolved from `ww_si` directly (not from anything the trait's own source names), so the item type's own
  crate doesn't need a `use` of `Timed` — only `ww_si` as a dependency (needed anyway for `Timed<T>`'s `t: Second`).

- Generated code names each user type by the path other crates see (API-46): the shortest one through `pub mod`s and
  `pub use` re-exports (by name, renamed, glob), recorded in the definition, instead of `<crate>::<Name>`. A type in
  a `pub mod` no longer needs a root re-export, and a marker `units::Volt` next to an alias `Volt` (the ww_si 0.2
  layout) is the marker. Equal definitions at different paths are separate entries of the types array.
- The walker follows renamed imports (`use units::Volt as V;`) to their definition (API-46).
- Type aliases in APIs (API-45): `pub type Volt = Quantity<VoltUnit>;` and generic ones (`type Reading<T> =
  Timed<Quantity<T>>`, const parameters too) are found like structs and enums (in lib.rs, modules, `use` imports and
  globs) and stand for what they name: the right-hand side is converted in the alias' crate, with each parameter
  replaced by its argument. An alias is not a definition of its own in the API model. They were an error ("Type .. not
  found").
- `PhantomData<T>` fields are left out of a struct's definition in the API model (zero bits on the wire, DER-15); the
  parameter stays in the definition's generics, used by no field.
- `Series<'i, T>` / `SeriesOwned<T>` in APIs (SW-60, CLT-29): the API model has them as `Type::Series`, with
  `#[series(opaque)]` fields marked (`Field::series_opaque`); generated servers and clients use the types as written.
  The stream serializers name the value's lifetime (`'i`): `Series` is invariant over it.
- A cached bundle in `~/.wire_weaver/` that doesn't read back in this ww_self format is written again (it was kept,
  and hosts couldn't use it).
- Self-referential types in APIs (API-44): `enum Expr<'i> { Neg(RefBox<'i, Expr<'i>>), Lit(i32) }`, `struct Tree<'i>
  { children: RefVec<'i, Tree<'i>> }`, directly or through other types, were an error ("Self-referential type .. is
  not supported yet"). A definition goes into the types array once, its references to itself point at its own index.
  A cycle through a generic definition is an error naming the cycle.

- Generic user types in APIs (API-43): `Timed<Ampere>`, `Window<4>`, `Reading<i16>`, `Tagged<'i, T>` as arguments,
  return values, properties, stream items and fields, through `crate_walker` into dependency crates. A generic
  definition goes into the types array once with its parameters, each use is an instance with its arguments (types,
  integer and bool literals, `const` items, a const parameter passed on, defaults); generated code uses the types as
  written (`TaggedOwned<String>` on the owned side). `load_crate` (snapshots) includes generic definitions, so
  `ww_si::Timed` is left out of device introspection data. A const parameter that isn't an integer or `bool` is an
  error naming the type.

- The model parser accepts the `validate = path` directive of `#[derive_shrink_wrap]` (SW-58) and ignores it.
- The model parser accepts the `series` directive of `#[derive_shrink_wrap]` (SW-60) and ignores it.
- A crate's API snapshot leaves out derived types with type parameters (DER-14, `ww_si::Timed<T>`): the API model has
  none yet.

- Server and client codegen store every definition left out of the introspection data in the definition cache
  `~/.wire_weaver/definitions/` (EVO-9), so a host on the same machine can put back definitions of a device built from
  another revision of an unpublished crate.
- Observed properties in std clients (CLT-28): per trait level with `+observe` properties (not under a resource
  array) the client module has `<Trait>Update` (`<Trait>UpdateOwned` with owned fields, the sparse struct of the
  level's `PropertyUpdate`), `<Trait>Latest` (latest value per property with its receive time) and `<Trait>Observe`
  (`Option<ObserveMode>` per property, with setters), and the level client gets `observe(cfg)`. See
  `docs/api/properties.md#observing`.

- Observed properties on the server (SRV-18): for an API with `+observe` properties the generated server answers
  `RequestKind::Observe` on a trait level (validated in full and clamped by `ww_stream::observe`, entries refused one
  by one, a malformed request or more than 16 refused entries fail as a whole with nothing changed, a level under a
  resource array answers `OperationNotSupported`, an answer that doesn't fit the reply buffer undoes the request)
  and generates `ObserveState` (one table per level, sized at compile time), a sparse `<Trait>Update` per level, `mark_changed_<name>()` (called after a `value_on_changed` write that
  changed the value) and `poll_properties(out, medium, now_us, buf)`, which sends one `PropertyUpdate` per level per
  call, earliest deadline first within the level's budget. The user's server provides
  `fn observe_state(&mut self) -> &mut api_impl::ObserveState` and depends on `ww_stream`; `ww api scaffold` prints
  both. See `docs/api/properties.md#observing-changes`.
- `sparse` (DER-13) is accepted in `#[derive_shrink_wrap(..)]` of API types; the API model now carries it
  (`ItemStruct::sparse`, `Field::slot`, TOOL-11) instead of describing such a struct as a plain struct of `Option`s,
  so a dynamic decoder reads it correctly.
- Generated clients read a `const` item once per connection (API-36): `read_<NAME>()` uses
  `Commander::prepare_const_read`, later reads answer from the client's cache.
- `#[errors(Common(InUse, Refused), Nack, ..)]` on a trait method (API-32): parsed and checked against the variants
  of the method's error enum (and of the enum in `Common(..)`), an unknown or repeated name, a list on a method without
  `Result` or on another item is an `ErrorListError` that `#[ww_trait]` shows on the name. The list goes into the
  model (`ApiItemKind::Method::errors`). Generated clients document it (`# Errors`, each entry with its variant's doc
  line) and check it: a device error outside the list logs a warning (`PreparedCall::with_error_list`). Nothing
  changes on the device or on the wire. `internal::ww_self` re-exported for `wire_weaver_derive`.
- `#[errors(..)]` also on stream functions (`#[stream(..)] fn`, about the `Err` of the open's `Result`) and above a
  `property!` with an error type (about that type, for reads and writes) (API-32), with the same checks, into
  `ApiItemKind::StreamFn::errors` / `Property::errors`. Generated clients document them (`# Errors` on the stream
  function and on `write_<property>`) and check them: `PreparedStreamOpen::with_error_list`,
  `PreparedWrite::with_error_list`. `#[errors(..)]` on `stream!`, `sink!`, a `const` or `ww_impl!` stays an error, now
  saying why.
- Accepts the `display` directive of `#[derive_shrink_wrap(..)]` (DER-12): a type using it is no longer rejected
  with "unsupported directive 'display'" when introspected from a trait. It has no effect on the API model or
  generated server/client code (`core::fmt::Display`/`core::error::Error` are Rust-only, not wire-defining).

### Fixes

- `multi_req = true` servers no longer panic on host input (CLT-15): a multi request on a path at the depth limit
  (16) is answered with `BadPath` instead of indexing out of bounds, a deferred method inside a multi request with
  `OperationNotSupported` (a method the `method_model` defers is not called at all) instead of `todo!()`. An index
  that fails is answered with an error in its own slot and the others go on; answers that don't fit into the scratch
  buffer fail the request with `ResponseSerFailed`.
- `MultiCall` and `MultiWrite` are dispatched as calls and writes with their `MultiArgs` (they ran as reads), each
  index answered like in `MultiRead`; `MultiWrite` answers with `EventKind::Value`. `MultiArgs::Different` is a
  serialized `Vec<Vec<u8>>` with the arguments of each index.
- Server code of a stream function whose error type borrows (`fn frames() -> Result<(), LogError<'i>>`) compiles with
  the handler signature `ww api scaffold` prints (`RpcResult<Result<(), LogError<'_>>>`) (API-35): the generated
  `StreamOpen` dispatch kept the handler's result, which borrows `self`, alive across `new_stream_session()` and
  `stream_<name>().open(..)` (E0499), so handlers had to return `'static` errors. The `Ok` value is now taken out of
  the result before the stream's state is touched. Nothing changes on the wire.
- Bit-sized numbers `U1`..`U64` / `I2`..`I64` (`u7`, `ub10`, `i2`, ..) used directly as a method argument, return
  value, property, stream or sink type generate `wire_weaver::shrink_wrap::un::U7` etc. in server and client code;
  `ww_codegen!` panicked with `not yet implemented` (SW-48). Types that only contained them were fine.
- Trait clients (`client = "trait_client"`) name the client's own trait in global paths of nested levels too; they
  named the nested trait with an index chain starting at the outer one.
- A crate with `version.workspace = true` (`wire_weaver` itself) can be walked: a type reached through its
  `prelude` failed with `No version found in Cargo.toml`. Crates only passed through on a path are no longer listed in
  the API bundle's `ext_crates`.
- Stream items and property notifications (`stream_data_ser().<stream>()` and the `_send` / `_send_blocking`
  variants) of a type that doesn't end on a byte boundary or has sizes of its own (a `bool` or nibble enum at the end,
  a `&str` or `RefVec` inside) are written on their own (`to_ww_bytes`) between the event header and the event's
  sizes. Written in place, the item's last bits shared a byte with the event's path length and were lost, and its
  sizes mixed with the event's, so the host could not read it (e.g., `ww_dfu::PlanAck`). Byte-aligned items without
  sizes of their own are sent exactly as before; devices built with older code send the broken form for the others
  and need a rebuild.
- Fixed-size arrays in method arguments and return values are generated as `[T; N]` (they were `[N; T]`, which
  didn't compile), in server and client code and in `ww api scaffold` output.
- A method returning a borrowed type inside another type (`Result<RefVec<'i, T>, E>`) keeps its lifetime in the
  generated server (`RefVec<'_, T>`; it was `RefVec<, T>`).
- `sink!` of a borrowed struct (`sink!(plan: PlanSegment<'i>)`) generates a valid turbofish in the server's write
  handler (`PlanSegment::<'_>::des_shrink_wrap`).
- The std client's argument struct of a method that takes a `Vec` or `String` is named `<Method>ArgsOwned`, as
  `derive_shrink_wrap` requires for owned types; such methods failed to compile.
- Generated code names `wire_weaver::shrink_wrap::RefVec` (and `RefBox`, `Nibble`, `UNib32`) by their full path, so a
  crate that depends only on `wire_weaver` compiles.
- `ww api scaffold` names `wire_weaver::shrink_wrap::tail_bytes::TailBytes` by its full path in byte sink handlers.

### Breaking

- `const` items of a `#[ww_trait]` are served without a `get_<name>` handler (API-36): the generated server code
  declares `pub trait <RootTrait>Consts` and reads each value from the server struct's impl of it, an associated
  const (`const BOARD_BOARD: BoardSummary<'static> = ..;`, a Rust const) or a `fn` (`fn board_board(&self) ->
  BoardSummary<'_>`, a value fixed at boot or link time) as picked by the new `ConstModel` (`const_model = "..."`).
  Servers move their `get_<path>_<NAME>` handlers into that impl, `ww api scaffold` prints it. `GenServerConfig`,
  `GenServerConfigRaw` and `ServerScaffoldConfig` have a new field `const_model`.
- Stream functions (API-31): every stream is opened by calling it with `RequestKind::StreamOpen`. Servers
  implement, for every `stream!`, the open handler named like the stream (`fn <name>(&mut self, cx, ..) ->
  RpcResult<()>`, return `Ready(())` to accept) and `close_<name>(cx)`; sideband `Close` goes to the latter,
  `sideband_<name>` only gets the other commands. Clients open with `<name>(args).call()` / `.blocking_call()`
  instead of `<name>().await` / `<name>_blocking()`. `ww api scaffold` prints the new handlers.
- Generated std clients (CLT-24): a method returning `Result<T, E>` returns `PreparedCall<T, CallError<E>>` (was
  `PreparedCall<Result<T, E>>`), a property with a user error type `PreparedWrite<CallError<E>>` (was
  `PreparedWrite<E>`), one without `PreparedWrite<Error>` (was `PreparedWrite<()>`). See `wire_weaver_client`.
- `GenServerConfig`, `GenServerConfigRaw` and `ServerScaffoldConfig` have a new `omit` field (API-16): struct
  literals in `build.rs` scripts need `omit: vec![]`.
- Every generated server handler takes `cx: &mut wire_weaver::Context<'_, impl EventOut, Medium>` as the first argument
  after `&mut self` (`BlockingEventOut` for `use_async = false`): methods and `sideband_*` instead of
  `msg_tx: &mut impl MessageSink`, and newly `get_*`, `set_*`, `changed_*` and `write_*`. `valid_indices_*` don't.
  Run `ww api scaffold` to see the expected signatures.
- Generated `process_request_bytes(bytes, scratch, out, medium)` takes `out: &mut impl EventOut` (or
  `BlockingEventOut`) and the medium instead of `msg_tx`.
- `GenServerConfig` and `GenServerConfigRaw` have a `medium` field, `ServerScaffoldConfig` too.
- Generated client `write_<property>` returns `PreparedWrite<UserError>` (`PreparedWrite<()>` without one) instead of
  `PreparedWrite<Result<(), UserError>>`, see `wire_weaver_client` changelog.

- Generated servers follow `ww_client_server`'s seq change: `Request::seq` is `UVlq32Backfill` and `Event::seq` is
  `UVlq32`, deferred `*_ser_return_event()` methods take a `u32` seq. Wire-incompatible with clients and devices built
  before this change.
- The API hash (`API_HASH_NO_DOCS`/`API_HASH_WITH_DOCS`) is calculated over the introspection data as a device sends
  it, with known traits and types left out, so it changes for APIs using `ww_stdlib` traits or types. A device and a
  client built with `wire_weaver_core` versions that know different snapshots report different hashes for the same
  API, which falls back to the per-resource compatibility check.
- The API hash covers `ww_self_version`, which now follows the `ww_self` crate version: a device and a client built
  with different `ww_self` versions report different hashes for the same API, with the same fallback.
- `#[flag] name: bool` fields are recorded as `TypeOwned::Flag` in introspection data and snapshots, they were a
  plain `bool` and didn't say that the `Option` or `Result` field `name` has no flag of its own, so dynamic clients
  misread such types. Introspection data, API hashes and signatures of types with relocated flags change
  (`ww_version::Version` and `FullVersion`, `ww_si::SIExp` and the types containing them). A device and a client
  built on different sides of this change report such types as incompatible (`bool` vs `flag`).

### Features

- Stream functions and counted / reliable streams in codegen (API-31): `#[stream(T, counted | reliable)] fn
  name(args) -> Result<A, E>` and `#[counted]` / `#[reliable] stream!`. Server: open with typed arguments and result,
  resume by cursor, close, `Ack` / `ResendFrom` into `ww_stream`, a read returns `StreamStatus`, state through
  `stream_<name>()`, sessions from `new_stream_session()`; `stream_data_ser().<name>_send` (counted), `<name>_push`
  (reliable) and `<name>_event`, and `poll_streams(out, now_ms, buf, budget)` on the server sending stored events by
  priority and the device's `Query`s. Client: `<name>(args)`, `<name>_resume(cursor)`, `<name>_status()`. Scaffold
  and introspection too (`docs/api/stream_reliability.md`, `tests/streams_reliable`).
- `Delta<'i, T>`, `DeltaOfDelta<'i, T>` and `XorFloat<'i, T>` (and their `..Owned<T>` forms) in `#[ww_trait]` APIs
  (SW-50): arguments, return values, properties, stream and sink items and fields of API types, as
  `ww_self::Type::Delta` / `DeltaOfDelta` / `XorFloat` in introspection data. `T` is checked: `u8`..`u64`,
  `i8`..`i64` for the first two, `f32` or `f64` for `XorFloat`.
- Optional items (API-16): `#[optional]` / `#[optional(group)]` on trait methods, properties and streams go into the
  model (`ApiItem::optional`); `GenServerConfig::omit` / `GenServerConfigRaw::omit` (`Vec<codegen::omit::Omit>`,
  `Omit::always(path)`, `Omit::when(cfg, path)`) leave them out of a server: no dispatch arm, no handler, the level's
  fallback arm answers `Unimplemented` for ids of the trait, the introspection data lists them (one variant per
  combination of `omit_if` conditions, under `#[cfg]`). Only optional items can be left out, any other path is a
  compile error naming the trait's optional items and groups. `ServerScaffoldConfig::omit` leaves their stubs out.
  `#[optional]` on `ww_impl!` is rejected. See `docs/api/optional_items.md`.
- Types imported with a glob (`use wire_weaver::prelude::*`) are found, after the ones defined or imported by name
  (STD-16, for `CommonError` from the prelude).
- Generated code names types of `shrink_wrap`, `ww_version` and `ww_error` through `wire_weaver::`, so a server or
  client crate needs no dependency of its own on them.
- An API crate can name `ww_error` types (`use ww_error::CommonError`) with only `wire_weaver` as a dependency, as
  for `shrink_wrap` and `ww_version` (STD-16).
- Types with the `no_future_version` and `future_version = <Name>` arguments of `derive_shrink_wrap` (SW-47) are
  read from API crates; the variant stays out of the API model like a written `#[future_version]` one.
- `NumericBaseType::UVlq32` / `UVlq64` map to `shrink_wrap::UVlq32` / `UVlq64` in generated type definitions
  (STD-23).
- `UVlq32` / `UVlq64` fields are numbers in the API model (`NumericBaseType::UVlq32` / `UVlq64`), and map back to
  `shrink_wrap::UVlq32` / `UVlq64` in generated type definitions (STD-23); they were unresolved user types.
- `Delta<'i, T>`, `DeltaOfDelta<'i, T>` and `XorFloat<'i, T>` (and their `..Owned<T>` forms) in `#[ww_trait]` APIs
  (SW-50): arguments, return values, properties, stream and sink items and fields of API types, as
  `ww_self::Type::Delta` / `DeltaOfDelta` / `XorFloat` in introspection data. `T` is checked: `u8`..`u64`,
  `i8`..`i64` for the first two, `f32` or `f64` for `XorFloat`.
- A `#[future_version]` enum variant (SW-16) is left out of the API model (`ww_self`): it is no variant on the
  wire, adding it later changes neither introspection data nor snapshots.
- Servers serve requests addressed by a global trait path (API-20, `PathKind::GlobalFull`): the trait is looked up
  wherever it sits in the API tree, its crate version checked for protocol compatibility, and the request continues
  from there; `ErrorKind::TraitNotFound` otherwise. Global paths don't depend on the user API version, so a host can
  reach `ww_dfu::BootControl` or info traits on a device with any version of its API. Traits under a resource array
  can't be reached this way; when a trait is implemented several times, the first one (depth first) answers.
  `PathKind::GlobalCompact` is answered with `TraitNotFound` for now: compact ids of traits are not in the API model
  yet.
- `MaxLen<T, N>` (SW-19) in `#[ww_trait]` method arguments, return types, properties, `stream!`/`sink!` items and
  types, `N` an integer literal, `{literal}` or a `const` of the API crate's `lib.rs`. Carried into introspection as
  `ww_self::Type::MaxLen`. Byte streams and sinks with a bound keep their raw `TailBytes` wire form; the server
  rejects a longer sink write (`ArgsDesFailed`), a stream send of a longer value returns `MaxLenExceeded`.
- Generated `no_alloc` servers have `<METHOD>_REQUEST_MAX_LEN` and `<METHOD>_RESPONSE_MAX_LEN: Option<usize>` per
  method, the longest request and reply message, `None` when a part is unbounded (first step of API-18). Check a
  message buffer against them at compile time.
- `#[credit] sink!(..)`: credit-based flow control for a sink (API-28, `docs/api/streams.md`). Generated servers call a
  new handler `credit_<name>(&mut self[, index_chain]) -> &mut ww_client_server::credit::SinkCredit`, check the
  position of each write, call `write_<name>` only for writes in order, answer `CreditQuery` themselves and send
  `Credit`/`Resend` events (credit counts bytes of items, the serialized value of each write); the server scaffold
  includes the handler and a `SinkCredit` field. Each credit sink gets `<SINK>_MAX_ITEM_BYTES: Option<u32>` on its
  level's `<Level>StreamSerializer` (and `stream_data_ser().<sink>_max_item_bytes()`, `stream_data_ser()` is a
  `const fn`), the largest item, from `MAX_SIZE` (for a byte sink, its `MaxLen` bound), None when unbounded, for
  `SinkCredit::sized_for()`. A bounded byte
  credit sink checks the length before the write takes a position. Generated clients open
  credit sinks with `Commander::prepare_credit_sink()`.
- `medium` server codegen option: type (usually an enum) handlers get from `cx.medium()`, `()` if not set.
- `stream_data_ser()` has `<name>_send(.., out)` and `<name>_send_blocking(.., out)` for every stream, sending through a
  handler's `cx` or `server.sink()`, and the same serializers for `ro` / `rw` properties: property updates are sent
  as stream data on the property's path. Generated clients get `observe_<property>()` /
  `observe_<property>_blocking()` returning a `Stream` of them.
- Deferred methods get `<method>_send_return(out, seq, ..)` and `<method>_send_return_blocking(..)`, serializing the
  reply in one pass, `seq` from `cx.reply_to()` of the deferred call.
- Introspection works for `use_async = false` servers as well (sent through `cx`).
- `load_crate()` loads all `#[ww_trait]`/`#[ww_api_root]` traits and `#[derive_shrink_wrap]` types defined in a crate
  into an `ApiBundleOwned`, with traits and types from other crates replaced by `SkippedFullVersion` references
  carrying the signature of the left out definition. Types re-exported from the crate's modules with `pub use` are
  included too. Used by `ww api save` to save crate snapshots.

- Introspection data sent by a device leaves out traits and types known from the snapshots embedded in
  `wire_weaver_snapshots` (`ww_global` and `ww_stdlib` crates), referring to them by crate version, name and signature
  instead (e.g. `examples/all_gpio_api` goes from 4363 to 72 bytes). Only definitions identical to the snapshot are
  left out. `transform::skip_known()` does it. Generated clients embed their own API in the same form.

- Server codegen emits `API_HASH_NO_DOCS`, `API_HASH_WITH_DOCS` and the compile-time `API_ID` string for USB
  identity strings.

- Generated `stream_data_ser()` has `<name>_sideband(sideband, scratch)`, `<name>_sideband_send(sideband, out)` and
  `<name>_sideband_send_blocking` for every `stream!` and `sink!`: the device sends a sideband event on its own, from a
  handler (pass `cx`) or from the event loop.
- `gen_server_scaffold()` with `ServerScaffoldConfig` generates the user side of a server as Rust source: a server
  struct (with fields for `value_on_changed` properties), a stub for every handler the server codegen expects,
  with the resource's doc comments, and the matching `ww_codegen!` invocation. Method, getter and setter stubs return
  `Unimplemented`, valid indices stubs allow no index. Used by `ww api scaffold`.

### Fixes

- A stream sideband request whose `sideband_<name>` handler returns `None` is answered with `EventKind::Written`
  instead of nothing, so the host doesn't keep its seq until a timeout. Hosts built before this change accept the
  answer as a reply to the request.
- `method_model = "..=deferred"` servers compile again: generated `<method>_ser_return_event` used an undefined
  `request` for unit methods, `RefVec` instead of `TailBytes` for the return value and `Error` without a lifetime.

- Types and traits can be referred to through modules: `mod ty; use ty::Ty;`, `crate::`/`self::` paths, and paths
  longer than `ext_crate::Ty` (e.g. `ext_crate::module::Ty`). `ww_version` and `shrink_wrap` used through
  `wire_weaver`'s re-exports (e.g. `use wire_weaver::prelude::*;`) resolve without a direct dependency on them.
  All of these failed with "Dependency not found" or "Only support `MyType` and `ext_crate::MyType`".
- Generated client methods no longer declare an unused 128-byte `args_scratch` buffer when `no_alloc` is not set.

- Loading a self-referential type (e.g., containing `RefBox<Self>`) fails with an error instead of overflowing the
  stack.

- `#[default = ..]` on fields of API types accepts any expression (e.g. `#[default = None]` as in the docs), not only
  string literals, which failed to load. Only the presence of a default is recorded in introspection data for now.

- Generated std client sets `client_version` to the API crate's `<TRAIT>_FULL_GID`, so the host and device check
  version compatibility during link setup instead of treating the client as dynamic.

### Documentation

- Docs: product names written WireWeaver and ShrinkWrap in prose.

## 0.4.0 - 07 Jan 2026

### Features

- Property_model support with get_set and value_on_changed options.
- Method_model deferred passes seq number to method and uses Option<return ty> to determine whether to answer
  immediately or not.
- Serialize return value for deferred methods.
- Harden USB link implementation.
- #[derive(ShrinkWrap)]
- Implement repr un enums.
- External types support in shrink_wrap attr.
- U1..=U63 support, #[fixed_size] and #[dynamic_size] attributes for derive_shrink_wrap attribute macro.
- I2, I3, .., I63 support.
- Propagate ident spans, among other things makes output look better in IDE
- #[owned = "feature"] attribute to generate TyOwned from Ty<'i> and serdes code for it.
- Subtype scaffold.
- Replace #[final_evolution] with #[final_structure], add #[self_describing] and #[sized] attributes, implement const
  asserts.
- Handle #[default = None] on evolved types.
- ww_impl! proc macro that generates ww-trait server or client implementation in place.
- ww_trait support in separate files, multiple API levels.
- Implement resource array support for methods, properties, streams and API traits.
- Implement RefBox<'i, T>
- Check that flag order is LIFO.
- Property access mode.
- ww_si, ww_can_bus, ww_numeric and other library types
- Trait client structs
- Use the index chain in client codegen as well.
- Tuple and array support.
- Ww_trait: emit proper compiler error if lifetime on a referenced type is incorrect.
- Const properties
- Global trait addressing support
- Client: split methods into 2 - one with default timeout and the second with explicit value.
- Treat [T] and &[T] as Vec/RefVec<T> in API
- Stream sideband channel, document ww_client_server
- Partial stream client support
- Stream client subscribe
- Methods and streams tests
- Trait array server, client and integration test
- Support super and crate in ww_api macro.
- Error sequence ID in generated server code to help identify exact errors
- Blocking client for methods
- Generate connect_raw() and connect_raw_blocking()
- Reserved resource kind
- Scaffold introspect
- Stream and array of streams data serializers at any depth

### Bug Fixes

- *(api)* Support derive with paths.
- User types returned from methods directly.
- Option in argument position.
- Collect methods and streams doc comments.
- Use ww_repr instead of repr for clarity, generate discriminant fn in ww_repr attr macro.
- Always add ww_repr in wire_weaver_api macro
- Treat strings as Unsized
- Handle Unsized in Option and Result
- Automatically switch to Owned type in client codegen if no_alloc == false, and add a use statement.
- Multi level traits
- Make whole API level owned when no_alloc = false
- Generate connect client methods only if async_worker+usb is used
- Array of streams on client
