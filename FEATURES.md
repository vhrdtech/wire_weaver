# WireWeaver features and roadmap

This file is the single source of truth for what WireWeaver supports, what is being worked on and what is
planned, for humans and AI agents alike. No other tracker keeps status.

## How to use this file

- **Status** of each item:
  - ✅ done
  - 🚧 in progress or partly done (the note says what is missing)
  - 📋 planned
  - 💡 idea, not committed to
  - ⛔ blocked (the note says on what)
  - 🔍 probably done or obsolete, needs a check before closing
  - 🧪 done and tested on the host; the check on hardware is open (the note says what to check)
  - 🐛 known bug, not fixed yet (the note says how to hit it)
- **Target** is the release an item is planned for. `v0.5` is the next release (crates.io has 0.4.0). `v0.5.x` is
  the next compatible release after it: `v0.5.1` if nothing turns out to be breaking, otherwise the next minor. An
  item without a tag is not scheduled. ``rg '`v0.5`' FEATURES.md`` lists the release scope.
- **IDs** (`SW-3`, `CLT-12`) are stable per area: never renumber or reuse one. A new item takes the next free number
  of its area, also when it is inserted in the middle. Commit messages, CHANGELOG entries and code `TODO`s
  (`// TODO(SRV-4): ...`) use the bare ID. Text for people names an ID with a 2-4 word kebab-case slug from its
  title (`SW-3 string-and-vec`), never bare.
- Items are grouped by area. Each area lists what works first (✅), then the open items ordered by target.
- A finished item is updated in the same change: it is marked ✅, moved up to the done items of its area and given
  a pointer (docs page, crate, test or example). Done items stay. An item that turns out to be obsolete moves to
  [Dropped and superseded](#dropped-and-superseded) with a one-line reason.
- Wording: the bold title names the thing as a noun phrase. A done item says in one to three sentences what it does
  for the user, then gives its pointer. An open item says what is missing or wrong and what done looks like. No
  history: who found it, when or how goes to the commit or the log.
- The book's Reference links this file on GitHub (`docs/reference/feature_trackers.md`); no copy of it is in the
  book. Nested lists and paragraphs inside an item are indented by 4 spaces.
- New ideas go into the matching area as 💡. Small code-level gaps stay `TODO` comments in the source; only those that
  limit users or block a feature get an item here.

## Wire format (`shrink_wrap`, `SW`)

shrink_wrap, its derive macro (`DER`) and its size bench (TEST-17) are tracked in their own repository
([romixlab/shrink_wrap](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md)). Their items keep their ids
there, each with a pointer under [Dropped and superseded](#dropped-and-superseded). This area holds the C runtime
(`shrink_wrap_c`), the conformance corpus and the API model.

- ✅ **SW-43 C99 runtime** (first step of API-26) — `shrink_wrap_c/shrink_wrap.{h,c}` reads and writes the wire format
  from C99 without `malloc`, also with a 16-bit `char` (TI C2000), and keeps the first error as in SW-41. It is checked
  against the Rust crate with golden vectors and a two-way proptest, also on truncated and corrupted input
  (`crates/device/shrink_wrap_c/tests`). Not ported: `TailSize`, the series types, the `_latch` / `finish_no_lens` code size tricks.
  Docs `docs/c.md`.
- 📋 **SW-66 128-bit numbers in the C runtime** — `shrink_wrap_c` stops at 64 bits; `u128` / `i128` (two `u64` halves in
  C) are missing. Done: the conformance cases `int.u128.max` and `int.i128.min` pass in C.
- 📋 **SW-67 Conformance cases for `no_future_version` and `#[series(opaque)]`** — No case turns off the `Unknown(u32)`
  catch-all (SW-47) and then feeds an out-of-range discriminant; that case needs hand-written reject bytes. No
  `Series<T>` (SW-60) case has a field marked `#[series(opaque)]`, so its column form is untested (TEST-25 lists both).
- 💡 **SW-75 `INib32` in the C runtime** — `shrink_wrap_c` has no signed nibble varint codec (its `Op` enum, FFI
  declarations and `shrink_wrap.{h,c}` know only `UNib32`). Done: `Op::INib32`, its zigzag-and-nibble encode and decode
  in C, and golden and cross tests as for SW-43. This closes the C gap of SW-24's cases `inib32.one_nibble`,
  `inib32.two_nibbles`, `inib32.min` and `inib32.max`.

- ✅ **API-1 Methods, properties, streams and sinks**, nested traits (`docs/api/overview.md`).
- ✅ **API-2 Arrays of resources** with `ValidIndices` and a built-in array size getter returning a range or list.
- ✅ **API-3 Global traits** from `ww_stdlib` (`impl Trait`) and trait attachments (`examples/all_gpio`).
- ✅ **API-4 Results** — Methods return `RpcResult` (`Ready`, `Defer`, `Unimplemented`); properties return
  `GetResult`/`SetResult`, with user errors and property errors.
- ✅ **API-5 Request `Context` in every handler** — seq, medium, event out, deferred replies.
- ✅ **API-6 Event, `EventKind` and error builders**.
- ✅ **API-7 `match` on index slices**, the base of multi-read support.
- ✅ **API-8 `build.rs` codegen** via `gen_server`/`gen_client`, as an alternative to the proc macro.
- ✅ **API-9 Full name chains** in generated names, so nested items don't collide (`event_sideband`).
- ✅ **API-10 Type paths from Cargo** — the trait source path, and external types in API crates as full paths.
- ✅ **API-11 Sync and async servers, async / blocking / promise clients** from the same trait.
- ✅ **API-28 Credit-based flow control for sinks** — `#[credit] sink!(..)` lets the device grant credit in bytes of
  items, so its receive buffer holds as many items as fit and the host waits when out of credit. Writes carry their byte
  position, so a lossy medium resumes with go-back-N, and a compile-time check that the buffer holds the largest item
  rules out a deadlock. Device state `ww_stream::sink::SinkCredit` (API-34); the dynamic and Python clients and `ww_dfu`
  `StageBulk::plan` use it; see also CLT-18 backpressure. Docs `docs/nomicon/sink_credit.md`, test `tests/credit_sink`.
- ✅ **API-42 Credit-sink positions without a session limit** · `v0.5` — Sink positions count in `u64` on both ends and
  cross the wire modulo 2^28 (at most 4 bytes), so a session can run far past 4 GiB. The buffer is at most `MAX_WINDOW`
  (64 MiB), checked at compile time; the modulus is fixed on every link. Docs `docs/nomicon/sink_positions.md`.
- ✅ **API-43 Generic types in APIs** · `v0.5` — Generic structs and enums (DER-14, `Timed<Ampere>`, `Window<4>`,
  `Tagged<'i, T>`) work in every API position, and the dynamic client, `ww` and Python see concrete types. Hosts
  validate untrusted introspection data before they instantiate it (`ww_self::generics::prepare`), and the evolution
  check compares parameters by position and kind. Generics changed the introspection format: hosts and devices must be
  built with the same `ww_self`. Generic traits (`#[ww_trait] trait T<X>`) are not supported. Docs
  `docs/advanced/generic_types.md#generic-types-in-an-api`, `docs/evolution/rules.md#generic-types`; tests
  `tests/generics`, `ww_self` unit tests, `fuzz` target `introspection`.
- ✅ **API-44 Self-referential types in APIs** · `v0.5` — Types that contain themselves through `RefBox` or a list,
  directly or through other types, work in every API position (`ww_si::SIExpr` is one, STD-37). Hosts validate the
  cycles in untrusted introspection data, and values decode up to the reader's depth limit (`MAX_DECODE_DEPTH`, about 90
  levels on a 2 MiB stack in a debug build); Python objects are depth bounded. Docs `docs/advanced/recursive_types.md`;
  tests `tests/recursive`, `ww_self`/`wire_weaver_core`/`wire_weaver_client` unit tests, `fuzz` target `introspection`.
- ✅ **API-45 Type aliases in APIs** · `v0.5` — Plain and generic type aliases (`pub type Volt = Quantity<VoltUnit>;`,
  `type Reading<T> = Timed<Quantity<T>>`) work in every API position, found in any module or crate and through renames
  (API-46). The API model has no alias definitions: what an alias names is used directly (ww_si generic D2 a); alias
  definitions in `ww_self` are an idea for later. Generated code names a type by a public alias the source used where
  the generating crate can't name the expansion's crates (`exact_units` behind a ww_si alias). Tests `tests/generics`,
  `tests/serve_trait` (`alias_tests`), `wire_weaver_core` unit tests, `ww api tree`; docs
  `docs/advanced/generic_types.md#type-aliases`.
- ✅ **API-47 Resend and resume from inside a multi-unit event** · `v0.5` — A host may ask again for an event of several
  units (a block, a batch, API-41) from a position inside it, with a `Resend` or a resume from a cursor user code
  confirmed (`AckMode::Explicit`). The device sends the whole event again, and the host gives only the new units. Tests
  `ww_stream` `tests/sim.rs`, `wire_weaver_client` `stream_e2e_tests`; docs
  `docs/nomicon/stream_acks.md#positions-inside-an-event`.
- ✅ **API-46 Codegen names types by their module path** · `v0.5` — A type in a `pub mod` is named by the path other
  crates use (through `pub use` re-exports and renames) and needs no root re-export; `units::Volt` and a root `Volt` are
  two definitions. A type no other crate can reach is an error naming it. The path is part of signatures, so it changes
  introspection data and API hashes. Tests `tests/module_paths`, `tests/generics`, `wire_weaver_core` unit tests; docs
  `docs/advanced/types_from_crates.md#types-in-modules`.
- ✅ **API-88 Traits in private modules** — A trait of a private module that the crate re-exports with
  `pub use inner::*` is named by that path in generated code, so an API crate can be split into files freely.
- ✅ **API-31 Stream functions** — `#[stream(T, counted)] fn name(args) -> Result<A, E>` and `#[counted]` / `#[reliable]
  stream!(name: T)`: every stream is opened by a call with typed arguments and result, which the device's handler
  accepts or refuses. Counted and reliable streams resume by cursor and report a `StreamStatus`; reliable ones resend on
  the host's `Resend`. `ww api scaffold`, introspection, the compatibility check and API diff know them. Includes
  API-15. Not yet: reliable streams in resource arrays (`poll_streams` refuses them), the open arguments in
  `StreamStatus`, stream functions in the dynamic client and Python (CLT-23), streams that detach by themselves when the
  link goes down (a resume re-attaches). Docs `docs/advanced/lossless.md`, test `tests/streams_reliable`.
- ✅ **API-16 Optional items** — `#[optional]` / `#[optional(group)]` marks methods, properties and streams a server may
  leave out with `ww_codegen!(.., omit = [..])` or `omit_if(<cfg>) = [..]`, saving about 100 bytes of flash per item on
  Cortex-M. The device's model lists them, so clients and Python fail locally with `NotImplementedByDevice`. Whole
  traits: API-54. Not yet: the GUI (`wire_weaver_tool`). Docs `docs/api/optional_items.md`, test `tests/traits`.
- ✅ **API-54 Optional traits** — `#[optional]` on a `ww_impl!` (a single trait or an array) lets a server leave a whole
  trait out with `omit` / `omit_if`, as for API-16, and clients fail every call below it locally. `ww api scaffold` and
  `ww api tree` show it; `ww api check` classifies `#[optional]` changes. Not yet: `+observe` properties of a trait left
  out with `omit_if` aren't observed in either build. Docs `docs/api/optional_items.md#optional-traits`,
  `docs/evolution/rules_api.md#optional-items`; tests `tests/traits`, `tests/streams_batched`.
- ✅ **API-32 Per-method error lists** — `#[errors(CommonError(InUse), Nack, ..)]` lists the errors a method, stream open
  or property can return, checked against the error enum at compile time. The list is in the API model, rustdoc, `ww api
  tree` and Python `help()`, and clients warn when a device returns a variant outside it. Not yet: the generated
  client's property reads (only the dynamic client checks them), the GUI (`wire_weaver_tool`). Docs
  `docs/api/methods.md#error-lists`; tests `tests/methods`, `tests/properties`, `tests/streams_reliable`.
- ✅ **API-58 Effects of API items** · `v0.5.x` — `#[effect(read | edit | persist | destructive | permanent | outbound |
  actuate | reset | job)]` says what using a method, writable property or sink does, and every effectful item needs one.
  Introspection carries it (`ww_self::Effects`, model format 0.5.0), so the hub lets `read` calls through another
  program's claim (SRV-37), `ww info --effects` lists effectful items, and MCP tool annotations follow from it. Absorbs
  API-56 (`actuate`). Every API here and in ww_stdlib is annotated. Docs `docs/api/metadata.md`; tests
  `wire_weaver_core` (`effects_*`), `tests/hub` (`claimed_bus_refuses_others_calls_and_writes`), `wire_weaver_cli`
  (`effects_list_what_changes_something`).
- ✅ **API-71 Track attribute on streams** · `v0.5.x` — `#[track(points | spans | series, dims(..), flags)]` on a stream
  says how a recorder lays it out on a tape; introspection carries it (`ww_self::Track`, model format 0.6.0). `ww api
  check` breaks on another layout or flags word or a dropped dimension, and accepts an added one. `ww_tap`'s `LinkTap`
  streams are points; `ww_tape_bundle` and `ww_tap_decoder` (vhrdtech/ww_tools) read the layout. Docs
  `docs/api/tracks.md`; tests `tests/track`, `wire_weaver_core` (`transform::track`), `wire_weaver_evolution`
  (`track_changes`), `ww_snapshots` (`an_older_format_with_metas_reads_by_its_body`).
- ✅ **API-74 State track layout** · `v0.5.x` — `#[track(state, dims(..))]`: each item of a stream is its state from
  then on, until the next; a recorder writes it as an instants track with `TrackRepeat::State`, and a writer writes
  only changes. `TrackLayout::State`, model format 0.9.0 (0.8.0 files still read); the macro refuses `flags` with it.
  Docs `docs/api/tracks.md`; tests `tests/track`, `wire_weaver_core` (`transform::track`), `wire_weaver_evolution`
  (`track_changes`).
- 📋 **API-12 Max path depth computed by server codegen** · `v0.5` — `MAX_DEPTH` is hardcoded to 16 in
  `crates/model/wire_weaver_core/src/codegen/api_server.rs`. Done: codegen derives it from the API.
- 📋 **API-13 Error system without `unwrap`s in codegen** · `v0.5` — Codegen panics on bad input. Done: it reports errors
  with spans.
- 📋 **API-57 Device-level metadata** — Typed attributes on the API root or in a stdlib trait for what a device is:
  product, board revision, connectors with the resources behind each (so a label like "J4" points at pins and buses),
  supported clock sync (`ww_timebase` host sync and its sources). They go into introspection next to SRV-34's per-item
  `Meta`, shown by `ww info`, the hub's registry and GUIs. Design first: which part is fixed in the API (connectors,
  sync support) and which is per unit at run time (`ww_board_info`, serial, revision).
- 💡 **API-33 Narrow error types per method** — Generated per-method error enums with the crate enum's discriminants, as
  server handler return types only (`narrow_errors = true`), for a compile-time contract on the device. Not recommended
  for clients: friction in every driver crate.
- ✅ **API-35 Stream functions with a borrowed error type** · `v0.5` — A stream function whose error type has a lifetime,
  such as every IO family error holding `CommonError<'i>`, compiles on the server with the handler `ww api scaffold`
  prints. An `Ok` value that borrows from the server still can't. Test `tests/streams_borrowed_error`.
- ✅ **API-36 Const items served from a value** · `v0.5` — A `const NAME: T;` of a `#[ww_trait]` is served from a Rust
  const or, with `const_model = "NAME=fn"`, from a value fixed at boot (OTP, chip id, build id), with no `get_<name>`
  handler. Clients read it once per connection and cache it; `ww introspect` shows the values. The `ww_firmware_info`,
  `ww_board_info`, `ww_uid` and `ww_user_info` servers use it. Docs `docs/api/constants.md`, test `tests/consts`.
- ✅ **API-38 Observe requests** · `v0.5.x` — A client asks a trait level to send updates of its `+observe` properties on
  change, periodically or both, within a byte budget, and the device answers with what it granted. Updates of one level
  arrive together in one event (SW-55). Protocol `ww_client_server::observe` (`docs/nomicon/wire_stream_events.md`),
  device side SRV-18, host side CLT-28. Docs `docs/advanced/observe_levels.md`, test `tests/observe`.
- ✅ **API-63 Observing levels under resource arrays** · `v0.5.x` — A trait level under resource arrays
  (`browsers[i].state`) is observed per element: a client observing `browsers(2)` gets element 2's updates only. The
  device keeps a fixed pool of element tables per level (`observe_elements = K`, default 4) and ends observers when an
  element goes away; there is no wire change. Not yet: SRV-59 (marks from other tasks), API-64 (samples). Docs
  `docs/advanced/observe_arrays.md`; tests `tests/observe_arrays`, `crates/protocol/ww_stream/src/observe/tests.rs`.
- ✅ **API-66 Staged and timed actions** · `v0.5.x` — A write of a `#[staged]` property is checked and kept until a
  `RequestKind::Commit` at or above its path applies every staged value together, in declaration order. A request
  wrapped in `RequestKind::At` runs when the device's shared clock (`ww_timebase`) reaches its time, from a const-size
  static queue per link, and is refused with `ClockNotLocked` while the clock isn't locked. Chorus (CBUS-3) carries
  the same model on a bus. Docs `docs/advanced/staged.md`; tests `tests/staged`, `qemu-staged`; budget
  `just staged-budget`.
- ✅ **API-68 `ww_api`, the API crate prelude** · `v0.5` — An API crate depends on `ww_api` and writes `use
  ww_api::prelude::*`, never on the `wire_weaver` runtime; servers and clients keep `use wire_weaver::prelude::*`, which
  includes it. `tests/layers_lint` fails an API crate whose normal dependencies reach the runtime (TEST-36). Docs
  `docs/api/folder_structure.md`, `docs/evolution/crate_layers.md`.
- ✅ **API-70 Running totals over a plain sink** · `v0.5` — `ww_api::Totals<T>` sends the running sum of a sender's
  changes, so a lost write on a lossy link loses nothing and nothing waits: a pointer, a scroll wheel, a jog dial over
  UDP. `ww_stream::totals` (`no_std`) and `wire_weaver_client::TotalsSender` do the adding; the one gap is TR-33.
  Conformance case `api.totals.item`. Docs `docs/advanced/totals.md`, test `tests/totals`.
- ✅ **API-72 Keyed arrays with a key that borrows** · `v0.5` — `keyed!(detector by DetectorName<'i>)` takes a borrowed
  key on a `no_alloc` server and its owned form elsewhere; both write the same bytes, the input of a tape's
  `Segment::Key`. Test `tests/keyed`; [docs](docs/api/keyed_arrays.md#keys-that-borrow).
- ✅ **API-73 The model of an API root in a program** · `v0.5.x` — `ww_codegen!(crate :: Settings, bundle = "no_docs" |
  "with_docs")` embeds the root's API model as a const, so a program decodes values with no source or snapshot at hand,
  such as `ww_json`'s TOML codec over settings files. It needs no server or client and works in the API crate itself.
  Code `wire_weaver_core::codegen::bundle`; `ww_json` test `compiled_bundle_reads_levels_as_the_loaded_one`;
  [docs](docs/api/json.md#the-model-in-a-program).
- ✅ **API-75 Lengths from imported consts** — A `MaxLen<T, N>` bound, an `ArrayString<N>` or an array length takes a
  const imported by name or through a glob, or named by its path (`limits::NAME_MAX`, `crate::NAME_MAX`), as types
  are looked up; a missing one is named in the error. A typed const gives its number, `{ NAME_MAX.get() as usize }` of
  any `Fixed`, `Index`, `IndexFrom1` or `Seq`, in const arguments such as `Range<0, MAX>` too. Tests
  `wire_weaver_core` (`lengths_from_imported_consts`, `a_typed_const_reads_as_its_number`) and `tests/bounded`.
- ✅ **API-76 Glob re-exports that lead back** — A module importing a sibling's type through the root's glob re-export
  (`use crate::B` beside `pub use b::*`) resolves it: a glob whose module only leads back is passed over for the next.
  Test `wire_weaver_core` (`glob_re_exports_that_lead_back_are_passed_over`).
- ✅ **API-77 Code generated in an API crate's own tests** — `ww_codegen!(my_api::Trait, ..)` in the API crate's
  `tests/it`, examples or benches names the package's own library, which no package lists as a dependency: the walker
  takes the package itself. Test `tests/own_tests_api`.
- ✅ **API-79 Library code names only crates its normal dependencies reach** — Code generated into a library
  (`ww_codegen!(crate :: Trait, local_trait = ..)`) names a crate through the normal dependencies, which every build
  links, and takes an alias for a type whose crate only a dev-dependency reaches. Test `tests/dev_dep_alias_api`,
  `wire_weaver_core` (`dev_dependencies_name_only_what_normal_ones_dont`).
- ✅ **API-80 A device's own common-error detail type** · `v0.5` — `#[ww_api_root(detail = Holder)]` names the type
  of the typed details of the device's common errors (ww_base STD-138, on the protocol since SRV-98): `InUse { by }`
  can say which part holds a resource. Handlers, `serve_trait` servers and the scaffold return common errors of
  `Holder`, the generated client prints a detail's doc line ("In use by the LEDs") and decodes it with
  `typed::<Holder>()`, and the checker treats declaring, changing and removing the type by its own rules. The
  dynamic client, `ww` and Python do too (CLT-93). Test pair `tests/common_detail_api`, `tests/common_detail`;
  [rules](docs/evolution/rules_api.md#the-common-error-detail-type).
- ✅ **API-81 A device's short product name** — `#[ww_api_root(short_name = "pw")]` declares the word applications
  name devices by (`pw0`, `pw1`): 1 to 16 of `a-z0-9`, a letter first, checked at compile time. Clients read it from
  introspection (`ApiBundle::short_name`), hosts from the USB API id (`n=pw`, `ApiInfo::short_name`) and the hub's
  `DeviceEntry::short_name`; the checker lists changes as compatible. Test pair `tests/short_name_api`,
  `tests/short_name`; [docs](docs/api/traits.md#the-devices-short-name).
- 🐛 **API-82 A lock that names a tag object** — `cargo update --precise TAG` locks a git dependency at the annotated
  tag's object, not its commit. Cargo names the checkout after that object where the lock was written, but after the
  commit in a Cargo home that fetches it anew (a new PC, CI). The walker matches checkouts by the locked revision only,
  so there every `#[ww_trait]` and `source_bundle!` fails with "no checkout of". The error now asks for a lock that
  names the commit (`crates/model/ww_snapshots/src/cargo.rs`, `git_checkout`; test
  `a_locked_tag_object_without_its_checkout_asks_for_the_commit`). Open: peel the tag in Cargo's git database.
- 📋 **API-78 API traits defined in a test, example or bench target** — The walker reads only `src/lib.rs` and its
  modules, so a `#[ww_api_root]` defined in `tests/it/main.rs` is not found, and `ww_codegen!(crate :: Trait, ..)` there
  names the library. Done: the walker takes the macro's target root (call-site file and `CARGO_CRATE_NAME`, or the
  manifest's `[[test]]` path) with its own module tree, and a test crate defines and serves a trait.
- 📋 **API-69 Streams ending with a common error** — A stream the device stops (`Busy`, `NoPower`, `Fault`) ends with its
  `Close` sideband or an error of the API's own item type; the common error (STD-16) has no place in a running stream.
  Done: a `Common` end of a stream in `ww_client_server::stream`, and the client's stream handle ending with
  `Error::common()`. Filed with SRV-63.
- 📋 **API-64 Every sample of an element of a resource array** — `+batched` properties of a level under resource arrays
  can be observed in the other modes, but `Samples` is refused with `ModeNotSupported`: a level's batcher, outbox and
  sampler exist once per level, not per element (API-63). Done needs a sampler that takes the element's chain, and a
  batcher per element table.
- 📋 **API-62 `Transfer<Q, C>` as a codec in an API** — `Coded<Transfer<Narrow10, Pq>, ..>` in an API fails with "not a
  codec": the walker can't collect exact_units' generic curve-over-quantizer codec (LVL-9, STD-111). Its `Codec::DEF`
  builds `curve: Some(C::DEF)` over `..Q::DEF` from `Q`'s and `C`'s associated consts, not a literal the walker resolves
  without generics. The transfer curves `Pq`, `Hlg` and `Bt709` are only reachable through `Transfer`, so none has a
  walkable `CodecDef` either. Done needs generic-marker resolution like the `BUILT_IN` table of `Per<A, B>`/`Pow10<E>`
  and `generics::prepare` (API-43), not the attribute-literal mechanism STD-111 extended.
- ✅ **API-65 Parameter defaults through an associated type** · `v0.5` — A generic type whose parameter default names
  another parameter's associated type, such as `Niched<V, N, T = <V as RawValue>::Raw>` (exact_units), can be used with
  that parameter left out. A projection no impl answers is an error naming it. Tests `wire_weaver_core`
  (`transform/projection.rs`), `tests/generics` (`default_through_an_associated_type`); docs
  `docs/advanced/generic_types.md#generic-types-in-an-api`.
- 💡 **API-37 Const values in the introspection blob** — A codegen option to put `const` values into the device's
  introspection data, so `ww info` gets them with the link setup and no extra reads. It costs flash per device, so not a
  default.
- ✅ **API-41 Batched streams and properties on `Series`** — A stream or property marked `+batched`/`batched` sends
  `Series<Timed<T>>` (SW-60) batches instead of one item per event; the device owns the batch size (default 32) and the
  host picks the latency. Pushing an item is O(1) and interrupt-safe, and a resend of a reliable batched stream costs no
  re-encoding. Typed and dynamic clients, `ww stream <path> [--batches]` and Python's `recv_batch()` (numpy columns)
  give items one by one or whole batches; `ww` only for streams without arguments. The same mechanism serves
  API-39's batched observe; batch store and size bounds are SW-62. In the motor demo (`motor_sim`), every `Foc` property
  and `Control`'s 13 measured values are `+observe+batched`. Docs `docs/advanced/batched_streams.md`, test
  `tests/streams_batched`.
- ✅ **API-61 A time point per batched stream** · `v0.5` — `#[stream(T, batched(time = Tm))]` or `#[batched(time = Tm)]`
  stamps a batched stream's items with any `ww_si::TimePoint` the API crate can name, instead of `DeviceMicros<u32>`.
  Tests `wire_weaver_core` (`transform/util.rs`), `tests/streams_batched` (`slow_stream_in_millis`);
  [docs](docs/advanced/batched_streams.md).
- 🧪 **API-55 Compressed counted streams** · `v0.5` — A counted stream's events carry their item as LZ4 that copies from
  the items before it (SRV-27 `ww_lz4`), so a text stream such as a 6 Mbaud UART of shell or TUI output shrinks 3-5x and
  fits a slower link. The device opts in per stream with `ww_stream::codec::Compressed` (feature `lz4`); the API is
  unchanged, a host that doesn't know the codec reopens the stream raw (EVO-73), and the history restarts often enough
  that a link loss heals. Typed and dynamic clients and Python decode alike; `ClientConfig::stream_compression(false)`
  turns it off. Docs `docs/advanced/stream_compression.md`; example `examples/console`; tests `ww_stream`
  `tests::codec`, `wire_weaver_client` `compressed_stream_decodes_and_heals` and `unknown_codec_reopens_raw`,
  `tests/io_uart` `rx_compressed`. To check on hardware: Portwright's UART rx at 6 Mbaud (portwright FW-42). Not yet: a
  restart the host asks for, batched and reliable streams, sinks (host -> device).

## Server / device side (`SRV`)

- ✅ **API-39 Batched property samples (observe every sample)** — A `ro+observe+batched` property observed in
  `ObserveMode::Samples` sends every sample the device takes, batched as a `Series<T>` per update, with times shared by
  the level (API-49). The generated `<Level>Sampler::sample(t, ..)` is O(1) and safe to call from an interrupt; typed
  observers, the dynamic client, `ww observe --samples` and Python read the samples. The motor demo (`motor_sim` repo)
  runs on it, with `sample()` measured in an interrupt on an STM32H725 next to observe cells (API-50). Pointers:
  `docs/advanced/every_sample.md`, `docs/advanced/batching_inside.md#the-motor-demo-measured`,
  `docs/advanced/batching_inside.md#observe-cells-measured`, `tests/observe_batched`.
- ✅ **API-49 One time column per observe level (shared clock)** — The samples that one `sample(t, ..)` call takes for a
  level's `+batched` properties share one time column per update. Against a time column per property, it saves 36 % of
  the bytes and 52 % of the encode cycles on an STM32H725 (21 FOC properties). Pointers:
  `docs/advanced/batching_inside.md#which-rates-fit-an-mcu`, `tests/observe_batched`.
- ✅ **API-60 Types from crates that aren't API crates** · `v0.5` — An API can use types from a crate without
  `wire_weaver` or `#[ww_trait]`, such as `exact_units` (NUM-1), also when that crate derives `shrink_wrap` only behind
  a feature (`cfg_attr`). The crate is walked and snapshotted like an API crate, and generated code names its types
  through a crate that re-exports it. Pointers:
  `docs/advanced/types_from_crates.md#types-from-crates-that-arent-api-crates`, `tests/standalone`,
  `shrink_wrap/tests/cfg_attr.rs` and `field_attributes.rs`, conformance `cfg_attr.*`.
- ✅ **API-14 API crates with git and crates.io dependencies** · `v0.5` — The crate walker (`#[ww_api_root]`,
  `#[ww_trait]`, `ww_codegen!`, `source_bundle!`, `ww api`) follows git and crates.io dependencies, not only path
  ones, at the exact versions the build's `Cargo.lock` pins, checked against what Cargo compiled in a proc macro. A
  missing lock or source gives an error naming `cargo fetch`. A build script, which can't know the build's lock,
  reads only its own package: leaving it is a typed error naming the macro to use. Pointers:
  [traits](docs/api/traits.md#reading-source-from-a-build-script), `wire_weaver_core` `crate_walker::tests`,
  `inlined::tests`, `ww_snapshots` `tests/build_lock.rs`.
- ✅ **API-50 Observe cells: sampling a level from an interrupt in place** — `ww_codegen!(.., observe_cells =
  "root_foc")` lets an interrupt write a level's `+batched` values into a lock-free ring in a `static`, instead of
  calling `<Level>Sampler::sample`; the wire stays the same. On an STM32H725, a row of 21 FOC values takes 354 cycles
  instead of 412 at `opt-level = "z"`, with half the stack. The ring takes no flash. `ww api scaffold
  --observe-cells` prints it, and `just miri` tests writer and reader on two threads. Pointers:
  `docs/advanced/observe_cells.md`, `tests/observe_batched`, `examples_mcu` `foc_observe`.
- ✅ **API-52 A cheaper observe poll** — `poll_properties` of a level with `+batched` properties spends its cycles on the
  codec rather than on bookkeeping, with the same bytes. All 21 FOC properties at 25 kHz take 17 % of an STM32H725
  instead of 30 % at `opt-level = 3`. A batch is written without counting its bytes first, so the encoder is in flash
  once. Pointers: `docs/articles/series.md#high-rates-a-few-values-at-400-khz-to-2-mhz`,
  `examples_mcu` `foc_observe` and `high_rate`, `ww_stream` `cells_tests`.
- ✅ **API-21 `no_alloc = false` servers** — Servers generated for `std` have handlers that take and give owned types
  (`String`, `Vec<T>`, `FooOwned`), with the same reply bytes as a `no_alloc` server. `ww api scaffold --alloc` prints
  the owned signatures, and the hub API (SRV-28) builds on it. Pointers: `docs/advanced/hub_sharing.md#servers-on-a-pc`,
  the `methods`, `properties` and `streams` suites (`tests_common::Twin`).
- ✅ **API-67 Keyed resource arrays** · `v0.5` — `keyed!(flow by FlowKey)` after an array `flow[]` lets a client address
  the array's elements by a key instead of the index the device gave them, with `index_of`, `key[i]` and a `keys` stream
  of added and removed keys. It adds no request kind or wire format. Model and checks: `tests/keyed_api`, conformance
  `stdlib.keyed.*`; evolution and `ww api`: EVO-78; server: SRV-62; client: CLT-72. [Docs](docs/api/arrays.md).
- ✅ **API-85 Declared lifecycle of a level** — `#[lifecycle(hold = .., time = .., steps = ..)]` on a trait or a
  `ww_impl!` says how a level is held and brought to rest, `#[safe(..)]` on a property which value it takes then. Both
  are in the API model, and `wire_weaver::lifecycle` has the traits. The generated server has `Levels`, the accessors
  and the checks of armed levels, and nothing without a declaration. `ww api check`, `ww api diff` and the evolution rules know
  declarations. Page: `docs/advanced/lifecycle.md`. Pointers: `crates/model/wire_weaver_core/src/transform/lifecycle.rs`,
  `tests/lifecycle_api`, `crates/model/wire_weaver_core/src/codegen/server/levels.rs`, `tests/lifecycle/src/generated_tests.rs`.
- ✅ **SRV-61 Global ids for our own traits** — The API traits of vhrdtech and romixlab projects and the framework's
  test fixtures take `ww_global` ids by hand, like the standard library's: up to 63 for traits sent in hot bus frames
  (one byte as `UNib32`), 64-511 for the others. The codegen looks the id up by crate and trait name, so a
  `GlobalCompact` path and Chorus (CBUS-1) reach such a trait. `tests/global_ids` checks that every registered trait of
  this repository exists. [Docs](docs/nomicon/addressing_global_compact.md#ids-by-size).
- 📋 **API-17 Methods arguments to a user struct** · `v0.5.x`.
- 🚧 **API-18 Size analysis** · `v0.5.x` — Buffer sizes for events, arguments and outputs, calculated from the worst
  case. Done: `MAX_SIZE` of types (SW-19), and per-method `<METHOD>_REQUEST_MAX_LEN` / `<METHOD>_RESPONSE_MAX_LEN`
  consts in `no_alloc` servers, checked at compile time in `tests/bounded` and `examples_mcu/mcu_qemu`. Missing: the
  consts for properties, streams and sinks; the largest of them for a whole API, to size `ww_device` buffers such as
  `UdpBuffers<MAX_MESSAGE_LEN>`; exact sizes of nested trait paths instead of the full path's worst case. A client has
  them for every request and the whole API (CLT-117).
- 📋 **API-19 Change dispatcher match order** to process common requests faster · `v0.5.x`.
- 🚧 **API-20 Trait paths on the server side** · `v0.5` — Servers serve `PathKind::GlobalFull` requests (crate, version
  and trait name) and `PathKind::GlobalCompact` ones (the trait's `ww_global` id) wherever the trait sits, and answer
  `ErrorKind::TraitNotFound` otherwise (`tests/cross_version`, `docs/nomicon/addressing_global_full.md`). Every public
  `ww_stdlib` trait has an id in `ww_global/wire_weaver_gid.json`, guarded by `tests/global_ids` and
  `assigned_ids.lock`. The client sends compact paths and falls back to `GlobalFull` for devices built before an id
  existed; the tap decoder and `ww explain` name compact calls. It costs 64 B of flash on a Cortex-M3
  (`examples_mcu/mcu_qemu` `qemu-global-paths`). With introspection, the client resolves global paths from the
  introspection data, also under a resource array at index 0; without it, the server finds `GlobalFull` traits by hash
  (SRV-53). Missing: traits under a resource array on a device without introspection.
- 📋 **SRV-102 Global ids for other projects' traits** — A trait outside the vhrdtech and romixlab projects has no
  `ww_global` id, so it is reached by `GlobalFull` only and can't be named on a bus. Done looks like a range of
  registered traits, 1024-4095 (reserved in the registry, 2 bytes as `UNib32`), with its rules in ww_global's README,
  and `ApiLevel::compact_id` filled for such traits.
- 📋 **SRV-103 Delegated id blocks** — An organisation or a private project can't assign ids without publishing its
  trait names in `ww_global`. Done looks like blocks the registry records with their owner, like IEEE OUIs, and the
  owner's own file listing the names, which codegen and `ww api check` read.
  First case: firmware made from cannify_micro_template. Its owner adds a bus role of their own, and renaming the
  crate changes the role's `crate::Trait` key.
- 📋 **API-83 `#[ww_trait(gid = N)]`** — A crate whose trait has a registered id must wait for a `ww_global` release
  before its codegen sees the id. Done looks like `#[ww_trait(gid = N)]` in the source, checked against the registry
  or the owner's block file (SRV-103) by `ww api check` and a test. The standard library keeps "code never carries the
  number".
- ⛔ **API-22 Implement the same trait several times → enum selector** · `v0.5.x` — Stalled. At least a proper error when
  a trait is implemented twice (`tests/traits_api`).
- ⛔ **API-23 Index chain array → named arguments** · `v0.5.x` — Stalled. Generated structs with named index fields would
  show users the names in IDE lookup instead of bare array indices.
- 📋 **API-29 Bounds of resource array indices** · `v0.5.x` — `stream!(adc[8]: u16)` or `motor[1..=4]`, checked by the
  server before a handler is called and visible in introspection (`docs/api/arrays.md`). Lists and strings inside a
  resource's type are already bounded with `MaxLen` (SW-19). Observed levels under an array have a pool of element
  tables (API-63) and don't need the bound; with it, a firmware could size the pool to the array.
- 🚧 **API-30 Counted and reliable streams** · `v0.5` — Counted streams put a head in every event: flags, a length-coded
  64-bit `pos` in units the device names, `lost` and an optional device time `t`. Drops on the device, link losses and
  duplicates are then reported exactly, and item types carry no `seq`, `lost` or `t` fields (IO family D4, D5). Reliable
  streams add `Ack` / `Resend` / `Query` (go-back-N, grants in bytes), keep unacknowledged events in a store, and resume
  by cursor after a reconnect, with the latest values first and the backlog beside them. A send scheduler sets
  priorities between streams, and `cnt` counters are typed (`docs/advanced/lossless.md`). Done: the wire types in
  `ww_client_server::stream` (`StreamHead` byte-verified, `StreamCursor`, `StreamOpened`, `EventKind::StreamItem`,
  `RequestKind::StreamOpen`, the sideband), the sans-IO `no_std` `ww_stream` crate (`Counted`, `Reliable`, `Receiver`,
  `RamRing`, `Scheduler`, `StreamCnt`; tested over a seeded lossy link with random disconnects),
  `ww_self::ApiItemKind::StreamFn`, codegen (API-31), the host runtime (CLT-23) and the persistent store (SRV-15).
  Missing: credit sinks on it (API-34).

- 🧪 **API-34 Credit sinks on the stream protocol** · `v0.5` — Credit sinks share `Ack` / `Query` / `Resend`, sessions
  and resume with reliable streams, so a sink (UART tx, a DFU plan) continues after a reconnect, with nothing repeated
  or lost. Positions count units the host names per item (1 by default, the payload's bytes for a byte sink), and grants
  count bytes. Positions stay as API-42 has them (`u64` in state, modulo 2^28 on the wire), and the host keeps at most
  `MAX_WINDOW` bytes and units in flight; streams keep full `UVlq64` positions, as their gaps are unbounded. The host
  names the session in `StreamOpen`'s cursor, so a late duplicate open (UDP) doesn't reset a running session. Done:

    - `ww_stream::sink` (`SinkCredit` on the device, `SinkTx` on the host), `RequestKind::SinkWrite` / `SinkWriteUnits`;
    - generated server code (opened by `StreamOpen`, a read returns `StreamStatus`), the host `Sink` (`send_units`,
      `open_session`), the dynamic client, Python, `ww_dfu` and every test crate; the old `Credit` protocol and
      `ww_client_server::credit` are gone, and `ResendFrom` is now `Resend`;
    - resume: `Sink::cursor()`, sinks in `disconnect().keep_streams()` / `Commander::resume_streams()`, the generated
      `<sink>_resume(cursor)` after a host restart, `StreamError::SinkSessionLost` when the device lost the session, and
      Python `Sink.cursor` / `resume` / `ww.SessionLost`.

    Tests: `wire_weaver_client` `event_loop/sink_e2e_tests.rs` (a reconnect mid-transfer with lost writes, a rebooted
    device, a restarted host, a late duplicate open), `tests/credit_sink`, the 2C-APP-BULK DFU scenario. Docs:
    `docs/nomicon/sink_resume.md`. To check on hardware: TEST-26.

- 💡 **API-53 Sink functions** — `#[sink(T, credit)] fn uart_tx(config: TxConfig) -> Result<A, E>`, the counterpart of
  stream functions (API-31): a sink opened with a configuration and a typed result, with a new session exactly when the
  configuration changes. The wire has it (`StreamOpen { args }`); codegen and the host API are missing.
- 💡 **API-24 Guarded calls for critical resources** · `v0.5.x` — For safety-critical actions, such as starting a motor
  or switching high power, a request that happens to match predefined bytes must not be enough. Done looks like an extra
  check per resource ("strict mode"): a CRC over the resource identity and arguments, or a request/response challenge
  before the call runs.
- 🚧 **API-26 Generate C** · `v0.5.x`, and an **FFI example** — Generated C comes from the `ww_self` model, not from the
  derive's AST. A generator runs after the build on an introspection bundle (for example `ww gen c`) and writes `.h` /
  `.c` for an API's types on top of the C runtime (SW-43); later a device-side dispatcher, introspection as a const blob
  and `ww_framer`. None of that exists yet. The C header text that `fixed_layout` (SW-44, SW-45) and `head_tail` (SW-46)
  print from the derive moves to that generator over time. Other languages are generated the same way, and the
  conformance matrix (TEST-23) keeps the generated code byte-equal to the derive.

- 💡 **API-27 Standalone definition files with custom syntax** — APIs and types in their own files, with a friendlier
  syntax: nested levels, no macro calls, SI units. Two attempts failed, so approach this with care:

    - a YAML-based language, at the very beginning of this repository;
    - a custom syntax, which grew into a project of its own and took resources away from the actual work.

    Plain Rust with `#[ww_trait]` and `#[derive_shrink_wrap]` is the current answer. Revisit only with a concrete
    benefit that outweighs the cost of a parser, tooling and IDE support.

- 💡 **API-40 `value_on_changed` strings without an allocator** — A `no_alloc` server's field for a `MaxLen<&'i str, N>`
  property is `&'static str`, which a write can't fill. Done looks like a generated `shrink_wrap::ArrayString<N>` field
  (SW-57), and `ArrayVec<T, N>` for lists, so settings such as a device label can be `value_on_changed` too (STD-32).
- 💡 **API-51 Stream codecs across items** — A stream or observed property could send each item as a diff against the one
  before, derived per leaf for any `T`. Integers go as a delta or a delta of deltas, floats XOR-coded; enums, units,
  strings and `bool` as one "same" bit or the new value; a whole item as one "unchanged" bit. Byte items (UART or CAN
  frames) are XOR'd with the previous one or go through a small `no_std` LZ window (LZ4 across a counted stream's events
  is API-55). The codec is declared in the API (`#[stream(T, codec = auto)]`) and in the introspection data, so dynamic
  clients and Python decode it; keyframes go on open, after a gap and every N items. This is how strings and frames,
  which a `Series` batch can't take (no size bound), get cheaper per item. Prior art: Gorilla, Sprintz, Chimp, ALP.
- ✅ **SRV-1 `no_std`, no-alloc server**, IO-free generated code.
- ✅ **SRV-2 Sans-IO `DeviceLink`**, async `Server` with `wait()`/`handle()` for a user-owned event loop, and
  `blocking::Server`.
- ✅ **SRV-3 Fully split TX and RX flows** for every transport (no half-duplex interlock), framing without IO.
- ✅ **SRV-4 User handlers called straight from the RX loop**, transport glue extracted into `ww_device`.
- ✅ **SRV-5 Device descriptors**: serial, WireWeaver version, API id, version, hash and user label in the USB interface
  string.
- ✅ **SRV-112 The board in the USB API id** — `b=b135b`, a board's number and revision, in the USB interface string, so a
  host names a device's board before opening it. A firmware gives it at run time or in a constant
  (`api_id::with_board`, `api_id::Board`); hosts read `ApiInfo::board`, the hub's `DeviceEntry::board`, `ww list`,
  `ww info` and Python's `list_devices()`. Older hosts skip the field. The LAN announcement has no such field, as it
  has no label or short name. [Docs](docs/advanced/usb_inside.md#the-devices-identity-in-strings).
- ✅ **SRV-113 The hub's memory is bounded** — every queue of the hub that a device or a client fills has a bound: the
  largest introspection data a client takes, and 1 MiB of stream data. Data a slow client leaves is dropped and counted.
  A device past a bound loses its link with the hub, and each of its programs hears `GapReason::DeviceOverrun`. A client
  that leaves its answers unread, or has over 1024 requests waiting for one answer, loses its own tunnel only. Loopback
  echoes nobody asked for are dropped. Pointers: `ww_hub` (`forwards`, `TunnelQueue::cut`, `device::bounds_tests`),
  `ForwardSink`.
- ✅ **SRV-6 Media**: USB (embassy), RTT, WebSocket and UDP (both also on `embassy-net`).
- ✅ **SRV-7 UDP device medium** — `ww_device::udp` sends one frame per datagram over any datagram socket
  (`docs/transport/udp.md`). With one session, another host takes over by starting link setup. Several hosts: TR-28.
- ✅ **SRV-68 Several hosts on one UDP port** — A host program's `ww_device::udp::UdpPeers<S, PEERS>` (feature `std`)
  hands out a connection per host address on one UDP port; when all slots are taken, the host heard from least
  recently gives its slot up. A firmware serves several hosts with one server instead (TR-28). Pointers:
  `docs/transport/udp.md#several-hosts-on-one-port`.
- 📋 **SRV-88 Several hosts on a WebSocket device** — `ww_device::ws` accepts one client at a time, so a firmware on
  `embassy-net` serves one host over WebSocket but several over UDP (SRV-68). Done looks like a link per accepted TCP
  socket, up to a count chosen at build time, as `UdpPeers` has a slot per host address.
- 📋 **SRV-104 Events routed to their owner's session** — On a server of several hosts (TR-28), a reply goes only to
  the session that asked, but every other event (stream items, observe updates, seq-0 events) goes to every session
  that is up. Done means an event goes to its owner's session only: the owner (a `StreamOpened` session, or a
  per-connection `ObserveState`) holds the `ConnectionId`, and a seq-0 event carries its target connection out to the
  `Server`. Two limits to solve or document: `ObserveState` holds one config per level, shared by all sessions, and a
  stream reached by a global path needs its resolved path to find its owner.
- ✅ **SRV-15 Stream stores and backfill** — `ww_stream::store` keeps what a reliable stream (API-30) sent until the host
  acknowledges it: in RAM (`RamRing`), or in `LogStore`, a power-cut safe log on an SD card or NOR flash that keeps the
  session and positions across reboots. Tested with a power cut at every write (`crates/protocol/ww_stream/src/tests/log_store.rs`).
  Docs: `docs/nomicon/stream_log_store.md`.
- ✅ **SRV-16 Persistent RAM store** — `ww_stream::store::PersistentRamRing` keeps a reliable stream's store in RAM that
  survives a soft reset, so the logs before a crash reach the host (STD-26). CRC checks at boot keep garbage after a
  power-on from being taken for data. Tested with a fault after every byte written
  (`crates/protocol/ww_stream/src/tests/persistent_ram.rs`). Docs: `docs/nomicon/stream_persistent_ram.md`.
- ✅ **SRV-18 Observed properties on the device** — Servers of APIs with `+observe` properties answer `Observe` requests
  (API-38) and send sparse `PropertyUpdate`s (DER-13) from the generated `poll_properties`, within the link budget the
  host granted. Changes are marked with `mark_changed_<name>()`, and periodic properties are sampled through their
  getter. `Observe` is untrusted input, validated in full before anything changes. Levels under a resource array have a
  table per observed element (API-63); `+observe` properties in an array or `#[optional]` aren't observable yet.
  Pointers: `docs/advanced/observe_device.md`, `tests/observe`, `crates/protocol/ww_stream/src/observe/tests.rs`.
- ✅ **SRV-20 Deferred return helpers on nested levels** — Deferred methods on nested trait levels get their
  `_send_return` helpers too, named like the handler (`plug_vbus_cycle_send_return`). Pointers:
  `docs/api/methods.md#deferred`, `tests/methods` (`deferred_on_nested_level`).
- ✅ **SRV-21 Sync handlers in an async server** — `ww_codegen!(.., handler_model =
  "device.settings.*|meter.reading=async, _=sync")` makes each item's handlers `async fn` or plain `fn`, by a pattern
  over the item's path. On Portwright it saves 20.2 KiB of flash at `z`. `ww api scaffold --handler-model` prints it.
  Pointers: `docs/api/handlers.md`, `tests/observe` (a mixed server).
- ✅ **SRV-23 One observe table code for every level** — The observe table code is compiled once for all levels instead
  of once per level. On Portwright it saves 13.3 KiB of flash at `opt-level = 3`. Pointers: `crates/protocol/ww_stream/src/observe.rs`,
  `docs/advanced/observe_device.md`.
- ✅ **SRV-25 No fixed observe tick** — A device sleeps until something observed is due instead of polling every
  millisecond: `ObserveState::next_wake` gives the time, and any task or interrupt marks a change or wakes the server
  through a generated `ObserveSignal`, with no lost wake. `ww api scaffold` prints the signal. Pointers:
  `docs/advanced/observe_device.md#waking-only-when-something-is-due`, `tests/observe`, `tests/observe_batched`.
- ✅ **SRV-24 One observe loop for every level** — The generated `poll_properties` is one loop over the levels in
  `ww_stream::observe`, with per property only a `size` and a `write` arm; a value that can't be had at write time is
  dropped alone and counted missed, and an async getter is awaited in place (SRV-83). On Portwright it saves another 5.8
  KiB of flash at `opt-level = 3`, on top of SRV-21 and SRV-23. Pointers: `crates/protocol/ww_stream/src/observe.rs`,
  `docs/advanced/observe_device.md`, `tests/observe`, `tests/observe_batched`, `crates/protocol/ww_stream/src/observe/tests.rs`.
- ✅ **SRV-105 A device's error says what it means** — `ErrorOwned`'s text adds the meaning of its kind after the
  site: `ArgsDesFailed at item site 3 (args): the device could not read the arguments: a value it does not accept, or
  a number type its firmware was built without`. An in-process server says the same of arguments and values it cannot read (`by_path::decode_args`,
  `decode`). Pointers: `ErrorKindOwned::meaning` in `crates/protocol/ww_client_server/src/lib.rs`, `crates/protocol/wire_weaver/src/by_path.rs`.
- ✅ **SRV-22 Error sites numbered the same in every server** — An error's site number is fixed per site, the same in
  every server, so with the build and the request path it still pinpoints where the error came from. The host prints it
  (`Unimplemented at item site 2 (handler)`), and shared error arms save 1.7 KiB of flash on Portwright at 3. Pointers:
  `docs/api/errors.md#where-on-the-device-an-error-came-from`, `tests/methods`, `tests/traits`.
- ✅ **SRV-27 Streaming LZ4 encoder for byte streams** — `ww_lz4` (`no_std`, no alloc) compresses each chunk of a byte
  stream (UART RX, a log) into a standard LZ4 block that reaches back into earlier chunks: 512 B chunks of shell text
  compress 3.2-5.1x, against about 2x without history. A `Decoder` (feature `std`) reads the blocks on the host.
  Pointers: `crates/model/ww_lz4/tests`, `just test-lz4-c` (C liblz4 decodes the blocks). Device and host user: API-55.
- ✅ **SRV-54 Observe and the Series codec only where a firmware observes** · `v0.5` — Only a firmware that observes
  links the observe and `Series` codecs, with no feature to set; a server without `+observe` properties answers every
  `Observe` with `BadPath`. On a Cortex-M0+ (TEST-30), the floor of a one-method server drops from 26,274 to 14,510 B at
  `fw-z`. Pointers: `docs/nomicon/flash_left_out.md#observe-left-out-srv-54`,
  `docs/advanced/observe_device.md#what-observing-costs-a-firmware-without-it`, `tests/consts`.
- ✅ **SRV-34 Per-resource claims through the hub** · `v0.5.x` — A program claims a resource through the hub, and calls
  and writes of other programs at or under it are refused with `InUse { by }` (STD-16) without reaching the device;
  reads, streams and observe stay open. An API marks what is claimable and what overlaps with `#[claim(..)]`,
  `#[shares(pins = .., peripherals = ..)]` and `#[label(..)]`, carried in introspection; the stdlib IO traits are
  claimable. A claim belongs to the client instance (CLT-41) and drops with its last connection or at its ttl. Pointers:
  `docs/api/claims.md`, `docs/advanced/hub_claims.md#hub-claims-and-device-claims`, `tests/hub` (`claim*`), `ww_hub`
  (`claims`), `tests/traits` (`meta_in_introspection`). Later attributes: API-58 (effects), API-57.
- ✅ **SRV-106 Hub decodes a device's API off its thread** · `v0.5.x` — The hub decodes a device's introspection data
  (snapshot reads, a scan of `CARGO_HOME`) on a blocking thread, once per device, for claims and clock steering. Its
  other devices and clients go on meanwhile; a claimed device's requests wait for the decode in their order. Pointers:
  `ww_hub` (`device::State::api`), `tests/hub` (`stall::decode_never_stops_the_hub`), `ww_snapshots` (`gate`).
- ✅ **SRV-107 A connection's buffers follow its messages** — On hosts, every buffer of a server connection starts at
  4 KiB, grows up to the message limit when a message needs it, and is small again after a run of small messages. A
  received length allocates nothing before its bytes arrive. An answer longer than the scratch buffer is written
  again into one of its own; multi requests and commits, whose answers can't be made twice, take the limit while they
  run. Firmware keeps its fixed buffers. Pointers: `wire_weaver` (`grow`), `ww_byte_stream` (`read_buffer`),
  `wire_weaver_server` (`connection`), `tests/connection_memory`.
- ✅ **SRV-109 The hub sends its own API** — The ww hub answers introspection requests with its API and docs, so a
  program that doesn't know it (`ww.hub()` in Python) works on a PC without the hub's sources or snapshots. Pointers:
  `ww_hub` (`api`, `tests::api::the_hub_sends_its_own_api`).

- 🧪 **SRV-19 ECC-safe STM32 flash for stores** — `mcu/ww_ecc_flash`'s `EccSafeFlash` wraps any `NorFlash`
  (embassy-stm32's `Flash`), blocking and async, and reads it one ECC word at a time. A word with an uncorrectable ECC
  error, left by a power cut while programming or erasing, reads as zeros, so sequential-storage skips it. Without the
  wrapper the read is an NMI on STM32G0 (`FLASH_ECCR.ECCD`, handled through `on_nmi()` or feature `nmi-handler`) or a
  bus error on STM32H7 (`DBECCERR`, ignored under FAULTMASK + `BFHFNMIGN`). It is never `MultiwriteNorFlash`. The
  `nucleo_g0b1re` settings bin reads its `ww_settings` store through it. Strict mode, for bootloaders and image checks,
  is `EccSafeFlash::new_strict`, an `EccStrictFlash` whose read fails with `Error::Ecc { offset }` (`is_ecc()`) instead
  of zeros. chunky's feature `ww-ecc-flash` implements `chunky::ecc::EccError` for it (chunky ECC-2), for the B135
  bootloader and app. Both modes are host-tested on a simulated flash (`just test-ecc-flash`). Docs:
  `docs/advanced/ecc_flash.md`, `ecc_flash_hardware.md`. On hardware, a G0B1 (B153A) store survives 3000 resets in the
  middle of its programs and erases (TEST-21). On an STM32H725 (B135B) `examples_mcu/ecc_flash_h7` passes: both modes on
  real ECC errors, made by programming a flash word twice. To check: the zeros path on the G0, which needs a real power
  cut, as a reset never tears a G0 flash word (TEST-21).

- ⛔ **SRV-8 One crate per role for firmware and host** · `v0.5` — Blocked on generated code using absolute paths. The
  agreed direction, instead of putting everything into `wire_weaver` behind features or splitting by std/no_std:

    - `wire_weaver` stays lean (`shrink_wrap`, macros, `ww_version`, result types), since every API crate and
      `ww_stdlib` crate depends on it;
    - `ww_device` re-exports `wire_weaver`, `ww_framer` and `ww_link`, with features `usb-embassy`, `rtt`, `udp`, `ws`,
      `defmt`, `embassy-time`, `std`;
    - `wire_weaver_client` re-exports `wire_weaver` with transport features.

    Requires: codegen that emits paths through the role crate (or a `crate = ".."` argument or `proc-macro-crate`;
    `WIRE_WEAVER_REEXPORTS` in the crate walker is partly there), and `wire_weaver_usb_embassy` building in the root
    workspace or merging into `ww_device`. Separately: consider turning `wire_weaver`'s `std` default off.

- ✅ **SRV-12 Host server runtime** · `v0.5` — `wire_weaver_server` serves one API to many clients from a PC program, the
  counterpart of `wire_weaver_client`, on the program's own executor and with backends that need not be `Send`. Each
  connection gets its own backend, its peer and its `CallContext`; limits push back instead of dropping, overload is
  answered with `ErrorKind::Overloaded` (EVO-83), and shutdown is graceful. It has in-process and local-socket listeners
  (also from systemd socket activation); shared calls (SRV-65) run side by side, and slow calls end at their deadline
  (SRV-47). Byte-stream listeners are TR-19, and the hub serves its API on it (SRV-67). Pointers: [A service on the
  PC](docs/advanced/pc_service.md), `tests/host_server`, `crates/host/ww_local_socket/tests/activation.rs`.
- ✅ **SRV-69 UDP listener for wire_weaver_server** — `wire_weaver_server::udp::UdpListener` (feature `udp`) serves a
  connection per host address of one UDP socket, on SRV-68's table; the peer is `Peer::Addr`, with policy on top from
  SRV-46. Pointers: [A service on the PC](docs/advanced/service_udp_calloop.md#hosts-on-udp),
  `tests/host_server/src/tests/udp.rs`.
- ✅ **SRV-70 wire_weaver_server on a calloop loop** — `ww_calloop` lets a program on a calloop loop serve TCP and UDP
  clients through `wire_weaver_server`, with backends that aren't `Send`. Pointers: [A service on the
  PC](docs/advanced/service_udp_calloop.md#on-a-calloop-loop), `tests/calloop_server`.
- ✅ **SRV-49 Server forwarding to the local trait** · `v0.5` — `ww_codegen!(.., server = true, serve_trait =
  "api::Name")` generates a server whose handlers call the local trait (CLT-57), the same implementation in-process
  callers use, including nested levels and arrays (CLT-58). Items the trait leaves out are handlers written by hand;
  firmware links none of it (`just flash-budget` unchanged). SRV-46's authorization hook runs before any handler.
  `+observe` properties are observed through the trait's `observe_<name>`, watched in the connection's pumps; the
  batched `Samples` mode isn't served this way. Sinks run the trait's function per session, fed by the host's writes
  (CLT-76). Pointers: [docs](docs/advanced/serve_trait.md#observing),
  `examples/door_lock`, `tests/serve_trait`.
- ✅ **SRV-73 Non-Send local trait** — `ww_codegen!(.., local_trait = "Name", local_trait_send = false)` gives the local
  trait without `Send`, for single-threaded hosts whose state is `Rc`/`RefCell`; the client implements it and
  `serve_trait` serves it the same way. Pointers: [docs](docs/advanced/serve_not_send.md), `tests/serve_trait`
  `not_send`.
- ✅ **SRV-74 Backend end step** — `wire_weaver_server::Backend::end` runs after a connection's link went down and its
  last request ended, so a backend lets go of what its client held: keys pressed, covers, locks. Pointers: [A service on
  the PC](docs/advanced/service_pushing.md#when-a-connection-ends), `tests/host_server`.
- ✅ **SRV-75 Listeners that stop alone** — A program can stop its TCP or UDP listener and move to another address while
  its connections go on, and an error about one client no longer ends every connection. Pointers: [A service on the
  PC](docs/advanced/service_udp_calloop.md#moving-to-another-address), `tests/calloop_server`, `tests/host_server`.
- ✅ **SRV-77 Mount prefix rewrite and global paths** — What crosses a mount slot (SRV-76) is rewritten in the envelope
  only, never decoded with the mounted API's types, and without a wire change. A global trait path that the server's own
  tree doesn't have reaches into a mounted API (`wire_weaver_server::mount::MountedTraits`). Pointers:
  [Docs](docs/advanced/forwarding.md), `tests/mounts` `forward_to_a_backend`.
- ✅ **SRV-80 Mount prefix rewrite without a heap** — The prefix rewrite of SRV-77 runs in firmware too, with the same
  bytes and no heap (`ww_client_server::mount::MountPrefix<S>`); a decoded `Event` is 100 B of stack since shrink_wrap
  SW-87. It takes 648 B of stack for an observe update on thumbv7m at `fw-z`. Pointers:
  [Docs](docs/advanced/forwarding.md#forwarding-in-firmware), `ww_client_server`
  `fixed_and_vec_forms_give_the_same_bytes`, `examples_mcu/mcu_qemu` `qemu-mount-prefix`.
- ✅ **SRV-78 Mount forwarder** — `wire_weaver_server::mount` forwards a mount slot (SRV-76) to a backend process,
  another WireWeaver server on a byte stream, on tokio or calloop. A backend that goes answers its open requests
  `Unavailable` and closes its streams; a client's cancel passes on. Pointers: [Docs](docs/advanced/mount_server.md),
  `tests/mounts` `forwarder`, `tests/calloop_server`.
- ✅ **SRV-79 Caller identity and effects across a mount** — A mounted call is checked on both sides of the mount
  (SRV-78). The front's `Authorize` hook (SRV-46) sees the items inside the slot with the effects the backend declares
  (API-58), and the forwarder names the client in every request it sends on (EVO-85), so a backend that trusts it serves
  the request as that client's. There are no effect caps per mount yet (TR-24 adds peer authentication). Pointers:
  [Docs](docs/advanced/mount_access.md), `tests/mounts` `a_trusting_backend_sees_the_fronts_client`,
  `the_fronts_hook_sees_effects_and_arguments_inside_the_mount`.
- ✅ **SRV-81 Mount slot served in process** — `ww_device::mount` serves a mount slot (SRV-76) from a module in the
  firmware itself, a wasm module or a linked server, with no link and no heap, rewriting paths like SRV-77. Everything
  the module says is checked, and a fault unloads it. What several clients have open ends when the last one closes it or
  is gone. A call takes 5 581 instructions and 1.8 KB of stack on a Cortex-M3 at `fw-z`; effect caps go in
  `ModuleSlot::forward` with TR-24. Pointers: [Docs](docs/advanced/module_slot.md), `tests/mount_module`, `ww_device`
  `mount::tests`, `examples_mcu/mcu_qemu` `qemu-mount-module`.
- ✅ **SRV-92 Mount slot from a model built at run time** — `ww_device::mount::ModelModule` (feature `model`, on a host)
  serves a mount slot from a `ww_self` model built at run time, such as a plugin's settings table: a root of `const`,
  `ro`, `rw` and `wo` properties whose values a `PropertyTable` reads and writes by id. Requests get a generated
  server's answers, the slot's presence carries the model's hash, and the model with docs goes out in chunks over the
  slot's polls. Pointers: [Docs](docs/advanced/model_module.md), `tests/mount_module` `tests::model`, `ww_device`
  `mount::model::tests`.
- ✅ **SRV-123 API built at start, without a macro** — `ww_registry`: a firmware registers `static` cells as properties
  and functions as methods with a few calls, `no_std` and without a heap, and serves the result as the whole device or
  in a mount slot (SRV-81). Clients see units, ranges, enums and docs as of any API. After a mistake the device serves
  the property `setup_error`, which names the item in words. A method waits in a queue and runs in the firmware's loop;
  `method_in_interrupt` runs one where the server is polled. 8 properties and 2 methods on a Cortex-M0+ at `fw-z`,
  without live values (SRV-124): 53.3 KB of flash for the whole image, 3.3 KB of RAM, 2.3 KB of stack once at start,
  0.7 KB at most later.
  Pointers: [Docs](docs/advanced/run_time_registry.md), `ww_registry`, `ww_self::writer`, `ww_device::mount::flat`,
  `tests/run_time_registry`, `tests/mount_module` `tests::registry`, `just registry-budget`.
- ✅ **SRV-124 Streams and observed properties of a registry** — numbers pushed into a `ww_registry::stream::Stream` reach
  clients in batches at a set rate (`Item::batched`, 50 ms by default), and a changed cell reaches observing clients
  without code in the firmware: `Frozen::poll`, or the slot's polls. A full queue drops items and counts them, and
  unloading a module closes both. 4 clients at once (`CLIENTS_MAX`); one more is refused with `Overloaded`. On a
  Cortex-M0+ at `fw-z`: 10.2 KB of flash, which the feature `live` leaves out, 1.05 KB of stack for a poll with a batch,
  47 instructions for a push and 4,279 for an update (counted on a Cortex-M3). Pointers:
  [Docs](docs/advanced/run_time_registry.md#live-values-and-plots), `ww_registry::stream`, `ww_registry` `observe.rs`,
  `tests/run_time_registry` `streams`, `tests/mount_module` `tests::registry`. Not run on a board.
- 🚧 **SRV-125 Prototype layer over the registry** — `ww_sketch`: cells, methods and plots beside a blocking loop, the
  server started in one call. Works, in tests on a PC: `Sketch` with `plot`, `App::run`, `App::delay_ms`,
  `App::blink_error`, `poll` from an interrupt, `RttPort`, and `Port` for a medium of one's own. The example ran on an
  RP2350 over USB, with its chip ID as the serial number and new images without the button. Missing: a run on an RP2040
  and over RTT. Done: a sketch runs on a board, its loop blocks in `delay_ms` and the link stays up. Pointers: [Docs](docs/basic/sketch.md), `ww_sketch`,
  `ww_device::rtt`, `examples_mcu/sketch_rp2`, `tests/run_time_registry` `sketch`.
- 🚧 **SRV-126 C interface of the registry** — a static library with a header, no heap: properties on C variables, methods
  as C callbacks, bytes in and out. `ww_registry.h` has every number type, texts, enums, units by symbol, methods with
  arguments and a return value, streams, and USB, serial and UDP framing. A test holds header and Rust together, Miri
  runs the unit tests, `just registry-c` builds the library for five cores. Missing: a run on a board, nothing ran on
  one; Xtensa. Pointers: [Docs](docs/advanced/registry_c.md), `ww_registry_c`, `tests/run_time_registry` `c_interface`.
- 🚧 **SRV-127 Arduino library** — `WireWeaver.h`, a thin C++ layer over SRV-126 with a static library for each chip
  family. Works: the header, compiled and served on a PC by a test. Missing: transports, the compiled library. Done: a
  sketch builds in the Arduino IDE for an RP2040 and a client uses it. Pointers: `arduino/WireWeaver`.
- ✅ **SRV-128 A trait printed from a device** — `ww api trait` prints the API crate of a connected device or a saved
  bundle: the `#[ww_api_root]` trait with its docs, units, enums and types, so that a prototype built at start becomes a
  project. What the model lacks is a note, what a trait can't say an error. The printed crate's own model equals the
  device's but for the crate's name. Pointers: [Docs](docs/advanced/prototype_to_project.md), `wire_weaver_cli`
  `trait_print`, `just test-printed-crates`.
- ✅ **SRV-129 Requests into a slot name the API they were built for** — a request that comes after the module in a mount
  slot was replaced can reach another item of the new module, whose ids start again. The request then carries the first
  4 bytes of the API's hash (`ExtendedKind::InMount`, `ApiTag`), and the slot refuses one for another API, or without a
  tag, with `MountChanged` before anything runs. `presence` has a load counter, so a reload of the same API shows too.
  A commit names the load its values were staged in too (`ExtendedKind::InLoad`). A forwarding slot counts a link that
  failed after a write as one more load, for the client of that link alone (`Forwarder::presence`).
  Works: the types, their wire form (w3.3, feature `mounts`), clients and their mount views, the hub with its live
  handover, generated servers, `ModuleSlot`, the host's forwarder and `SlotView` in process, `ww` and Python through a
  `ModuleSlot` and over the forwarder. A request built for the module before is refused on every way into a slot, a
  timed one and one through the hub included. `ww` says so in one line, Python raises `SlotChanged`. Docs
  `docs/advanced/mounts.md#which-api-a-request-is-for`.
  Pointers: `ww_client_server` `extended`, `mount`, conformance cases `client_server.request.in_mount_*`
  and `in_load_*`.
- ✅ **SRV-130 Requests into a slot inside a mounted API are authorized** — the hook gets the items, effects and payload
  model of a request through every slot on its way, over a forwarder and in process. `Resource::mounts` tells each slot's
  path, API, tag and load. An inner API that isn't known is shown as unknown, and one that was replaced answers
  `MountChanged`. Docs `docs/advanced/mount_access.md#a-slot-inside-a-mounted-api`.
  Pointers: `wire_weaver_server` `mount/inner.rs`, `mount/routes.rs`, `wire_weaver` `slot`, `tests/mounts` `inner_slots`.
- 💡 **SRV-131 A forwarded commit is refused only for a real loss** — when a client's link through the forwarder fails, its
  staged values count as lost, also when the backend lives on and keeps them past the link. A backend could name a
  staging session at link setup: an optional number in `ww_link`'s `DeviceInfo`, `None` from older devices, set on
  `ww_device`'s and `wire_weaver_server`'s `Server` by a program whose `StagedState` outlives its connections. The
  forwarder would hold the commit until the next link is set up, and refuse it only when that link names another session
  or none. No backend known keeps staged values past a link, so the refusal is the safe answer until one does. After
  SRV-129.
- ✅ **SRV-132 A server that doesn't observe a property** — `ww_codegen!(.., not_observed = ["status", "bus"])` leaves
  `+observe` properties out of a server, by their path or their trait's: no slot, no code that sends them, observing one
  is refused with `NotObservable`, and the API and its hash stay. With all left out no `observe_state()` is needed and no
  observe code is linked. A server without `observe_state()` gets a compile error naming both fixes. `ww api scaffold
  --not-observed`. [Leaving properties out](docs/advanced/observe_device.md#leaving-properties-out), tests
  `tests/observe_gained`, `tests/derive_compile_fail` `observe_state_missing`, `tests/python_module`.
- ✅ **SRV-83 Two borrowed observable slot presences** — An async `no_alloc` server whose observed getters return values
  borrowed from the server (two slots' `MountPresence<'_>`) compiles, as each getter is read where its value is used. It
  costs 0.4 KiB of flash for 4 observed properties on a Cortex-M0+ at `fw-z`. Pointers:
  [Docs](docs/advanced/observe_device.md), `tests/mount_module` `both_presences_are_observed`.
- ✅ **SRV-85 Wasm modules in a mount slot** — `ww_wasm` runs a server compiled to `wasm32-unknown-unknown` in a mount
  slot (SRV-81), on wasefire-interpreter or on wasmi with fuel; a trap, running out of fuel or a bad reply unloads the
  module. Tested on B135B (STM32H725) over USB: a call takes 136 k cycles on wasmi and 3.9 M on wasefire-interpreter.
  Pointers: [Docs](docs/advanced/wasm_slot.md), `ww_wasm` `tests/interpreters.rs`, `examples/wasm_slot`,
  `examples_mcu/usb_stm32h725ig` `stm32h725ig-wasm-slot`.

- 🚧 **SRV-76 Mount slots** — A level whose API is known only at run time: `mount!(hub)` is one slot (`mount!(hub:
  hub_api)` names the expected API crate), and `mounts!(ext)` is slots keyed by `ww_api::mount::MountName` through a
  `keyed!` companion. Done:

    - the `ww_self` `Mount` item (model 0.7.0; the parent's hash covers the declaration only) and the slot's fixed level
      (`presence`, an observable `MountPresence`, and `api`);
    - server handlers `get_<slot>_presence` and `<slot>_request` with `MountRequest`/`MountAnswer`, and
      `ErrorKind::Unavailable` (`ww_client_server` w2.2);
    - introspection below the root reaching the handler, `ww api scaffold`, the generated client's `MountSlot`,
      `presence` in the dynamic client, and the evolution and authorization steps;
    - the rewrite (SRV-77), the forwarder (SRV-78) and the client view of the mounted API (CLT-84).

    Missing: the keys stream driven by mounts. The local trait's view of a slot is CLT-87. Pointers:
    [Docs](docs/advanced/mounts.md), `tests/mounts`.

- ✅ **SRV-98 Typed details of common errors on the protocol** · `v0.5` — A handler's common error carries a text or
  the device's typed detail (ww_base STD-138): the protocol holds it as `ErrorKind::Common(RawCommonError)`, the
  dispatcher writes a typed value through `ww_error::WriteDetail`, one copy for every item, and a host keeps the bytes
  (`RawCommonErrorOwned`) until `typed::<D>()` reads them. `ww_api::Error<'i, E, D = Infallible>`. The model has
  `Type::RawUnsized` with `Value::Raw` (model 0.11.0); `ww`, JSON and Python show such bytes as hex or `bytes`. Wire
  change EVO-101. A device names its own `D` with API-80. Conformance cases
  `common.detail.*`, test `ww_client_server` `typed_detail_round_trips`.
- ✅ **SRV-97 Compact global ids without introspection** — `global_paths` left out is `"compact"` on a device without
  introspection: the by-hash table of `GlobalFull` paths goes, and a client resolves such a path from the bundle it
  finds by API hash (INT-22). Portwright (z, fat LTO): 648 B less than `"full"`. A host without the bundle reaches only
  traits with a `ww_global` id (SRV-61; other projects: SRV-102). Test `cross_version`
  (`full_path_resolved_from_the_bundle_by_hash`). [Docs](docs/nomicon/addressing_resolving.md).

- 📋 **SRV-96 Slot handlers of a served trait** — `serve_trait` leaves `get_<slot>_presence` and `<slot>_request`
  to the program. Done looks like generated handlers that answer from the trait's `SlotView`: presence and its
  observing, and `MountRequest`s forwarded through `ByPath`.

- 📋 **SRV-87 No allocation inside a module's call** — A heap exhausted while a loaded module runs panics the firmware.
  wasefire-interpreter 0.5 allocates on every call (167 times for the example's `add`), and wasmi 2.0 grows its frame
  stack with an infallible push at each new call depth. Done looks like fallible or preallocated stacks in the
  interpreters, in a fork or upstream. Estimate: wasmi 0.5 day, wasefire-interpreter 2-3 days
  (`crates/device/ww_wasm/tests/allocations.rs`, task P2401#25nov-0205).
- 📋 **SRV-86 Fuel for wasefire-interpreter modules** — wasefire-interpreter 0.5 has no fuel or instruction limit, so a
  module that loops never returns from `process`, and the firmware task serving its slot hangs with it. Done looks like
  a step budget in the interpreter (upstream) or a watchdog that aborts the call. Estimate: 1-2 days with a fork, more
  for an upstream change (`crates/device/ww_wasm/src/wasefire.rs`).
- 📋 **SRV-9 Handle USB suspend/resume** · `v0.5` — Run until suspend, wait for resume, loop
  (`mcu/wire_weaver_usb_embassy`). Later (`v0.5.x`): detect the host going to sleep, keep the connection and inform the
  device.
- 📋 **SRV-10 Collect error codes into an ELF section** for easier error decoding · `v0.5.x`.
- 📋 **SRV-11 Link statistics** in `ww_device` (`TODO(SRV-11)` in `link.rs`).
- ✅ **SRV-67 ww_hub serves its API on wire_weaver_server** — The hub's own API (`ww_hub_api`) is served by
  `wire_weaver_server`, so it gets limits, shutdown, deadlines and cancel, and its events go out while a call runs. At
  exit its clients are told `Shutdown` or `HubHandover`. Device tunnels stay the hub's own. Pointers:
  [hub](docs/advanced/hub_sharing.md#the-hubs-api), `tests/hub_reconnect`, `tests/host_server`'s
  `connections_the_program_opened_are_served`.
- ✅ **SRV-46 Peer identity and policy** — A server knows who called from the transport only, never from what the client
  says: the local socket's user, the address, or a key handed in. `ww_local_socket::PeerPolicy` (`SameUser` by default)
  says who may connect, and `Server::authorize` asks an `Authorize` hook before every handler, with the items' meta
  (SRV-34), answering `Denied` otherwise. It feeds SRV-37; the same check for in-process calls is SRV-72; Windows
  accounts are SRV-71. Pointers: [A service on the PC](docs/advanced/service_access.md), `tests/host_server`,
  `ww_local_socket`'s policy tests.
- ✅ **SRV-71 Windows accounts in peer identity** — A named pipe's client is `Peer::Windows { sid, pid }`: its account
  as a `wire_weaver::Sid` by value, read from the token the pipe gives the server, so it belongs to the connection; a
  client whose account can't be read is refused. The pipe is owned by its account alone, made as the first instance
  of its name, and a client opens it at identification level. `Peer::Windows` exists with `std` only, so a firmware's
  `CallContext` keeps its size. Pointers: [A service on the PC](docs/advanced/service_local_socket.md),
  `ww_local_socket`'s `windows_pipe` tests (run on Windows), `wire_weaver`'s `sid` tests.
- ✅ **SRV-72 `Authorized<T, A>`: authorization of in-process calls** — `Authorized<T, A>` puts the same `Authorize` hook
  a host server uses in front of every level's local trait (CLT-57, CLT-58), with API-58's effects per item, so
  in-process calls are checked like remote ones. The hook may answer `Pending` (an approval a person gives), awaited
  within the call's deadline. Nothing changes on the wire. Pointers:
  [docs](docs/advanced/service_access.md#the-same-hook-in-the-same-process), [waiting for an
  answer](docs/advanced/service_access.md#waiting-for-an-answer), `tests/serve_trait` `authorized_calls_*`,
  `tests/host_server` `a_pending_verdict_waits_for_its_answer`.
- ✅ **SRV-93 The hook sees a request's arguments** — `Resource::payload` gives the `Authorize` hook (SRV-46, SRV-72)
  what a request carries: a method's or stream function's arguments, a property write's value, a sink item. A server
  lends it from the request and `Authorized` encodes it only when asked, as a client would. `Resource::payload_text`
  (feature `json`) renders it as ww_json text (INT-14) cut at a length the hook names, with a mounted API's model below
  a slot (SRV-79). Pointers: [docs](docs/advanced/service_access.md#what-a-request-carries), `tests/serve_trait`
  `authorized_calls_*`, `tests/host_server` `the_hook_renders_a_requests_payload`, `tests/mounts`
  `the_fronts_hook_sees_effects_and_arguments_inside_the_mount`.
- ✅ **SRV-108 The hook sees what is observed** — An `Observe` is asked as `Access::Observe` at its level, then as
  `Access::Read` of each property, by a server, `Authorized` and a slot's view: a policy that refuses a read refuses
  observing it. Pointers: [docs](docs/advanced/service_access.md), `tests/serve_trait` (`observe_path_tests`).
- ✅ **SRV-94 A refusal's reason** — `Denied::because` gives a refusal of the `Authorize` hook a reason, at most
  `DENY_REASON_BYTES_MAX` bytes, that reaches the caller in `ErrorKind::Denied` (EVO-96): `deny_reason()` reads it
  from the client's error and from `call::Error`, through a mount and in process alike. Pointers:
  [docs](docs/advanced/service_access.md#why-and-for-whom), `tests/host_server` `a_denied_request_*`,
  `tests/serve_trait` `authorized_calls_are_denied_or_wait_for_an_answer`, `tests/mounts`
  `the_fronts_hook_sees_effects_and_arguments_inside_the_mount`.
- ✅ **SRV-95 The principal a hook names** — `Verdict::AllowFor(Principal)` names whom a request runs for (the person
  who approved it); handlers and an `Authorized` implementation read it in `CallContext::principal`. A mount
  forwarder passes it on in `RequestContext::principal`, which a backend reads only from a trusted forwarder.
  Pointers: [docs](docs/advanced/service_access.md#why-and-for-whom),
  [mounts](docs/advanced/mount_access.md#the-approver-goes-on), `tests/mounts`
  `the_fronts_principal_reaches_the_backends_hook`, `examples/job_queue`.
- ✅ **SRV-100 A server's tag on every call** — A host that serves one API on several listeners, such as a person's
  socket and an agent's, tags each server with `Server::tag(ServerTag)`. Every call it serves carries the tag in
  `CallContext::server` (std only, so a firmware's context keeps its 80 B), and a `MakeBackend` reads it in
  `Connection::server`: the hook and handlers learn from the transport which listener a client came through, never
  from the client. Connection ids come from one counter of the process starting at 1, so two servers never share an
  id and none is `ConnectionId::LOCAL`. Pointers: `tests/host_server` `each_request_carries_its_servers_tag`.
- 📋 **SRV-90 Other Windows users of a pipe** — A Windows listener takes `PeerPolicy::SameUser` only; `Users` and
  `Any` are `Unsupported`. Done looks like a policy naming accounts and groups by SID, a DACL that grants them read
  and write but not `FILE_CREATE_PIPE_INSTANCE` (`FILE_APPEND_DATA` on a pipe: whoever holds it can add instances of
  the name and take clients), and `admits_account` checking the list.
- 📋 **SRV-91 Windows peers beyond the pipe** — A Windows account has no form in `ForwardedPeer`, so a mount
  forwarder passes a `Peer::Windows` client on as `Unknown`, and a server on stdio is `Unknown` on Windows. Done looks
  like a `ForwardedPeer::Windows` variant with its conformance cases, and stdio's peer as this process's account.
- 🚧 **SRV-47 Request context on the wire** · `v0.5` — A request carries an optional context (W3C trace context, deadline
  budget), `RequestKind::Cancel` drops one, and the error kinds `Denied`, `DeadlineExceeded`, `Cancelled` and `Internal`
  are appended (EVO-84). The server announces in link setup that it reads contexts (`DeviceInfo::request_context`), and
  the client announces its `ww_client_server` wire version (`LinkSetup::host_model_wire`). A client sends contexts and
  cancels only to such a server, and the server's new kinds reach an older client as `UserStr`
  (`ErrorKind::for_client`). Firmware is unchanged and never announces contexts. Done: `wire_weaver_server` drops a
  request at its deadline, queued or running, and on a cancel, answering `DeadlineExceeded` / `Cancelled`, which bounds
  D4's barrier. Handlers read the trace and the deadline left from `cx.call()`. The client sends its timeout as the
  deadline and `with_call_context`'s trace, and cancels a request that timed out or whose `call()` was dropped. Missing:
  the trace taken from the current `tracing` span (needs OpenTelemetry ids), a span per request in the server (RED
  metrics), the trace on a stream open, and the tap decoder showing contexts. Pointers: [A service on the
  PC](docs/advanced/service_requests.md#deadline-and-cancel), `tests/host_server`.
- 📋 **SRV-13 ww hub: one device, many programs** · `v0.5.x` — A per-user hub holds the devices (USB, RTT, later UDP) and
  serves every client over a user-only local socket (TR-16). It starts itself on first use and exits when idle (in the
  style of sccache or ssh ControlMaster, no system service), on Linux, macOS and Windows. It is itself a wire_weaver
  device with its own API (`ww_hub_api`). Without it, a second program gets "busy". Pieces: SRV-28 process and API,
  SRV-29 device multiplexing, SRV-30 version skew, SRV-31 clock sync, SRV-32 exclusive locks, SRV-33 federation
  (SRV-36..40), SRV-34 per-resource claims, TR-16, CLT-38..41, CLT-43, CLT-44, TOOL-17, TOOL-18; prerequisite API-21
  (done). Later API groups: logs to several viewers, shared captures (SRV-64), labels and settings, fault notifications,
  published (virtual) devices.
- 🧪 **SRV-28 Hub process and its API** · `v0.5.x` — Crates `ww_hub_api` (`Hub`: `info`, `handover`, `shutdown`, `keep`;
  `Registry`: `devices`, `clients`, `take`, `events`) and `ww_hub` (`docs/advanced/hub_sharing.md#the-hub-process`).
  There is one hub per user (`hub.lock`), and on its socket the preamble picks the hub API or a device. The API is
  served with generated `no_alloc = false` code on `ww_device::Server` per connection. Devices are enumerated without
  opening them, plus the CLT-38 holders, with plug, unplug, holder and client events, idle exit, `keep` and `shutdown`.
  Entry points: `ww hub serve`, `ww_hub::main_if_hub()`, the typed `ww_hub::client::HubClient`. Starting it detached is
  CLT-39's, `handover` is SRV-30's, and `take` came with SRV-29. Tested on Linux. To check: macOS and Windows (it
  compiles for both).

- 🧪 **SRV-29 Hub device multiplexing** · `v0.5.x` — Device tunnels in `ww_hub` (`docs/advanced/hub_tunnels.md`,
  `ClientConfig::hub_device`) let several clients share an open device:

    - one client event loop per open device (`Command::Forward` / `ForwardSink`), and a `ww_device::DeviceLink` per
      client tunnel that answers like the device, with seq remap;
    - stream opens counted per path and fanned out, observe settings merged per level, introspection from cache;
    - bounded per-client queues (stream data dropped and counted, replies never);
    - devices opened on demand and closed after a linger (30 s), lock file mode `hub`, `registry().take`.

    The hub reads only seq, path and kind, never a user API. E2E tests are in `tests/hub`. Measured against direct USB
    on three boards (`tests/hub/examples/hub_loopback.rs`): throughput as direct; 16 B round trips over USB FS 10-25 %
    fewer on an idle PC and 3-13 % under load, from the two extra process wakes. Limits: sinks and the sideband of a
    shared stream are the first client's, and streams on trait paths are not counted per client. Tested on Linux. To
    check: macOS and Windows.

- 🚧 **SRV-64 Captures through the hub** · `v0.5.x` — `ww_hub_api::Captures` starts, stops, saves and discards captures,
  sets their RAM limit (`set_ram_max`), and `watch` streams their records with a pressure policy. `ww_hub` records
  through an injected `CaptureHost` (`HubConfig::captures`, `wire_weaver_cli::Program::hub`,
  `wire_weaver_py::set_hub_host`). It taps a device only while captured and maps each forwarded request to its client.
  It checks `save` paths (absolute, new file only) and refuses save and watch to a relaying hub. Missing: eventfull's
  capture host (P2555 piece 8), so no shipped hub records yet. Pointers: `docs/advanced/hub_captures.md#captures`,
  `tests/hub` `captures`.
- 🧪 **SRV-42 Device flushes by priority, also deferred replies** · `v0.5.x` — The device answers by the request's
  priority (CLT-50); `Context::priority()` and `ReplyTo::priority` carry it to handlers. A reply to an urgent request is
  flushed at once from `Server::handle`. A deferred one (generated `<method>_send_return(out, reply_to, ..)`, sent
  through `Server::sink()` from outside `handle`) is flushed by the sink, which reads its priority
  (`SerializedEvent::priority`). Default-priority replies, immediate or deferred, wait for the accumulation window like
  everything else. `Sink::flush` (async and blocking) lets firmware send what waits now. Tests: `ww_device`
  `async_server::replies_flushed_by_priority`, `wire_weaver_client` `flush_e2e_tests`. To check on hardware: part of
  CLT-50's re-measure.
- ✅ **SRV-110 Loopback batches leave turns** — The async `Server` answers a loopback test message for at most 10 ms
  per `handle` call and keeps the rest of the batch for the next, so a device that serves two media in one task (USB
  and a network) answers the other between them. Before, 64 replies of 1 KiB held the task for 130 ms on a USB full
  speed device. The blocking server sends a batch whole. Pointers: `crates/device/ww_device/src/server.rs` (`Sink::loopback`),
  `crates/device/ww_device/src/tests.rs` (`loopback_batch_leaves_turns`). Portwright (B153A, 23 Dec 2026): the device sends 488.7
  test messages a second over USB alone, 496 before.
- ✅ **SRV-111 A deadline that passed is ready at once** — `Server::wait_until` asked the clock's timer also for a
  deadline in the past, and embassy-time's `Timer` is pending at its first poll. Beside a server that always had a
  message ready, `select` dropped the timer each time: a reply waited for its flush until that server paused, 0.1 to
  over 1 s on a Portwright under a loopback test. Pointers: `crates/device/ww_device/src/server.rs` (`wait_until`),
  `crates/device/ww_device/src/tests.rs` (`a_busy_server_does_not_hold_up_the_flush_of_another`).
  Portwright (B153A, 23 Dec 2026), calls over WebSocket beside `ww usb-loopback`: 154 of 154 answered, 66 to 114 ms
  while the device sends, 348 ms at most; up to 1.8 s before.
- ✅ **SRV-114 An ended connection leaves nothing behind** — `Server` kept a waker of every connection it ever served
  until its shutdown, and a waker keeps the memory of its task: a server that ran long grew with each client that came
  and went, and searched the whole list at each poll. A connection now holds a watch on the server's stage and takes
  its waker along when it ends. `MountCell` drops the senders of ended `presence_changes` streams when a new one
  opens, not only at the next mount. Pointers: `crates/host/wire_weaver_server/src/lifecycle.rs` (`Watch`),
  `crates/protocol/wire_weaver/src/slot.rs`, `tests/connection_memory` (`ended_connections_hold_nothing`).
- ✅ **SRV-115 A served reliable stream keeps its window** — a `serve_trait` server sent a reliable stream's items as fast
  as the service made them: a reader that paused grew without end, and since CLT-126 lost its link. The pump now counts
  what is on the way as a device does (`ww_stream::window::Window`, shared with `tx::Reliable`) and doesn't poll the
  service's stream while a window is unacknowledged. An Ack wakes it, a Query finds a lost Ack, a Resend opens the
  service's stream again with a new window. Both forms, `Pumps` and `LocalPumps`, plain and batched. Pointers:
  `crates/host/wire_weaver_server/src/reliable.rs`, `tests/serve_trait/src/flood_tests.rs`.
- ✅ **SRV-116 Streams and sinks go on beside a call** — a connection ran only shared calls side by side, so the Ack,
  Query and Resend of a reliable stream and the items of a credit sink waited behind a long call, and the data stopped.
  A `serve_trait` server now takes them beside the calls: one at a time, in their order, after any earlier request that
  runs alone, each through the `Authorize` hook and `requests_max`. Opens, closes and plain sinks run alone as before.
  Pointers: `runs_beside` in `crates/model/wire_weaver_core/src/codegen/server/shared.rs`, `Turn` in
  `crates/host/wire_weaver_server/src/connection.rs`, `tests/serve_trait/src/beside_tests.rs`.
- ✅ **SRV-117 An accumulation window of zero sends at once** — with `LinkConfig::accumulation_time` zero, what a turn of
  the server wrote goes out in that turn. It started a timer that had run out already, and tokio's timer waits for its
  next millisecond: 1.17 ms per call instead of 0.03. The client flushes the same way. Pointers:
  `LinkTable::on_data_written`, `tests/host_server/src/tests/byte_streams.rs`.
- ✅ **SRV-120 A long message on a slow link is no silence** — both sides ended a link after 10 s without a complete
  message, so one of 4 MB on a byte stream slower than 420 kB/s ended it halfway, although bytes came in all the time.
  On byte streams the bytes of a message still coming in now count as a sign of life: in the server, its mount links,
  the ww hub's tunnels and the client. Silence, also halfway through a message, still ends the link: a client notices
  it after 10 s, a server at the ping after that. Other media, WebSocket clients and `ww_device::Server` still count
  whole messages only. `Server::on_end` tells the host why each connection ended. Pointers: `ww_byte_stream`
  (`MessageReader::received`), `ww_device` (`DeviceLink::on_bytes`), `tests/host_server` (`slow_link`).
- ✅ **SRV-121 Constant answers made at build time** — a handler or a `const` item gives `Encoded<T>`, bytes the build
  script made with the ordinary encoder, so the firmware links no encoder of `T` and keeps no second copy. A build
  script that knows `T` with other features doesn't compile, by the type's wire hash. Pointers:
  `wire_weaver::Encoded`, `wire_weaver_core::encode_answers!`, `tests/encoded`, `just answers-budget`,
  `docs/api/constants.md`.
- 🚧 **SRV-122 Levels armed through the trait `Arming`** — a level that mounts `ww_arming::Arming` is armed, pinged and
  disarmed with ordinary calls, and the device writes its safe values when the pings stop, with about half the flash of
  the hold requests before it (SRV-118). `ww_device::arming` has the table, one deadline for each level, for async and blocking servers; `send-limit`
  gives up a write to a host that no longer reads. A level without the trait keeps its safe values at the
  start and before a restart; an API without a declaration costs nothing.
  `Arms::armed` and `last_end` show the whole device. `ww_arming` is on `w1`.
  Generated clients have `arm(who)`, and `ww_hub_api`'s `Hub::armed` names, lists and stops armed programs.
  The client library tells the hub by itself; behind an older hub it goes on alone, with a warning.
  The dynamic client arms with `DynResource::prepare_arm`, an immediate mode UI with a promise. `declared_safe` gives a
  level's declared values as bytes. Recordings and logs show no arming id, raw frames do.
  The hub refuses an arm past another program's claim and late arming calls, and passes pings and disarms. A gone
  program's queue is dropped, then its levels are disarmed as lost, then its streams close; a handover ends nothing.
  `ww arm` runs a program with a level armed, `ww lifecycle` shows and tests armed levels, `ww hub armed` and `ww hub
  disarm` list and stop programs. In Python `with level.arm(who)` arms a level; `ArmingLost` says why it was lost.
  Firmware arms a level of another board with `ww_device::client::arming`, async and blocking, without a heap.
  `examples/bench_supply` is armed (`bench_supply_arm`).
  `just holds-budget` counts what arming costs on Cortex-M0+ and M7, and fails when a ping needs a frame over 1 KB.
  Pointers: `ww_arming`, `crates/device/ww_device/src/arming.rs`, `crates/host/wire_weaver_client/src/client/arming.rs`, `crates/host/ww_hub/src/arming.rs`,
  `crates/host/ww_hub/src/device/arming_tests.rs`, `crates/model/wire_weaver_core/src/codegen/server/arming.rs`, `tests/arming`,
  `crates/host/wire_weaver_client/src/client/declared.rs`, `crates/device/ww_device/src/client/arming.rs`, `tests/board_peers`,
  `crates/tools/wire_weaver_cli/src/cmd/arm.rs`, `crates/tools/wire_weaver_cli/src/cmd/lifecycle/armed.rs`, `crates/tools/wire_weaver_py/src/arming.rs`,
  `examples_mcu/fw_budget/src/arming.rs`, `examples_mcu/qemu_icount/arming_fw`.
  Pages: `docs/advanced/arming.md`, `docs/advanced/lifecycle.md`.
- 💡 **SRV-41 Fewer wakes on the hub path** — The tunnel costs two extra process wakes per message (client, hub, client).
  16 B round trips over USB FS are 15 % (portwright) and 23 % (b200) fewer than direct on an idle PC (median of 7
  rounds), and 3.5 % and 12.6 % fewer under load. The hub's own USB round trip equals direct (480 µs against 510-600
  µs), and throughput and max-size transfers are as direct. Ideas if it matters: busy-poll the socket for a short window
  after a request (spends a core), or a shared-memory ring between client and hub with a futex or event for the wake.
  The decision is to keep it as is; measure with `tests/hub/examples/hub_loopback.rs` first.

- 🧪 **SRV-30 Hub version skew and handover** · `v0.5.x` — A hub serves every client whose link and API model versions
  its build can serve. A client that can start a newer hub asks the running one to hand over; only strictly newer
  replaces older, so it converges. A refusal names both versions and the fix. Built:

    - preamble version 2, with a skippable trailer carrying the client's `ww_link` and `ww_client_server` versions;
      version 1 is still read (versions unknown), and a client asks a v1-only hub again in v1;
    - the hub's window (`crates/host/ww_hub/src/window.rs`): SemVer-compatible with its build, plus earlier majors it keeps after a
      break (none yet), and status 4 with `Error::HubRefused` naming both sides and the fix;
    - `Hub::handover(socket)` (strictly newer only, `Event::Handover`, links closed with
      `DisconnectReason::HubHandover`, `Exit::Handover`);
    - `ww_hub::Bound::take_over` (own socket, then `hub.lock`, rename into place on Unix, the pipe anew on Windows), and
      `hub::ensure_running` replacing an older running hub with the program's own (`main_if_hub`, `WW_HUB_HANDOVER`,
      under `hub.start.lock`);
    - `ww hub replace` (`hub::replace_running_older`) hands over on request and refuses while a level is armed or held
      unless `--force`; `ww list` and the looking `ww hub` commands only warn of an older hub; `ww hub stop` tells a
      restarted hub from one that stayed.

    Docs: `docs/advanced/hub_handover.md#version-skew`, `docs/evolution/crate_layers.md#the-hub-and-version-skew`.
    Tested on Linux in `tests/hub_reconnect` (`versions.rs`, `handover.rs` with clients connected, `replace.rs` across
    processes). To check: macOS and Windows (it compiles for both).

- ✅ **SRV-31 Clock sync in the hub** · `v0.5.x` — The hub steers every open device that serves `ww_timebase::Clock` onto
  the PC's UTC and keeps it open for a sync linger (30 min), so boards stay steered between short-lived commands. A
  known device is steered after its first reading, from a rate cache shared with direct-mode programs. Steering pauses
  while a program holds the whole device (SRV-32), and programs holding a device directly steer on their own (CLT-46).
  `ww sync` shows it. Checked on Portwright and B135 through the hub: `Locked` 0.4 s after opening with a cached rate;
  residual against UTC on B135 within -5..-16 µs. Pointers: `docs/advanced/hub_clock_sync.md`,
  `docs/std_library/ww_timebase.md#one-steerer-at-a-time` (STD-49), `tests/hub` (`clock_sync`), `tests/io_timebase`.

- 🧪 **SRV-32 Device-wide exclusive and lending** · `v0.5.x` — Exclusive access to a whole device (DFU, settings writes)
  is a claim on its root path (SRV-34). Other programs' calls and writes anywhere on the device are refused, naming the
  holder, and `Hub::steering_paused` covers the hub's clock steering (SRV-31 skips the device while the claim holds,
  `tests/hub` `a_root_claim_pauses_steering`). `wire_weaver_client::hub::Exclusive` takes it when a hub holds the
  device, and is `None` when the program holds it directly. `ww dfu reboot | flash | confirm | revert` take it, `flash`
  across the device's reset. With `WW_HUB=off` they don't ask the hub (`tests/hub_reconnect` `hub_off`). Lending: `Claims::lend` (a root claim marked lent) closes the device, so tunnels get
  `Disconnect(Other(DISCONNECT_LENT))`. Until it is released, the hub refuses tunnels with `Status::Lent` and others'
  claims naming it; then it opens the device again if the hub held it. `Lent` / `Returned` events report it, and a
  crashed borrower or a ttl returns it. `ww hub lend DEVICE -- CMD` lends for one command (Ctrl+C reaches the command,
  its exit code is ww's), through `hub::Lend`. Clients reconnect after a lend with the `Lent` reason (CLT-40). Docs:
  `docs/advanced/hub_claims.md#the-whole-device`, `docs/advanced/hub_claims.md#lending-to-another-program`. Tests:
  `ww_hub` (`claims`), `tests/hub` (`exclusive*`, `lend*`). Lending was checked on a dev PC with `ww hub lend
  204B319B5431 -- sh -c '...; probe-rs reset --probe <J-Link> ...'` on Portwright while `ww sync` watched it through the
  hub. The hub paused its steering and closed the device 7 ms after the ask, the command ran, and the device was open in
  the hub again 3 ms after the return (1.4 s for the whole lend); `ww sync`'s connection came back and the board was
  `Locked` again 1.8 s later. To check:

    - `ww dfu flash` through the hub on hardware. No free bench board has chunky A/B: Portwright and B135 run in place
      without it. B135 could be provisioned with vb135's `just provision-ab-dfu`, but that erases its settings, so it
      needs the owner's decision.
    - No `ww settings` command writes to a device yet (`dump` reads a file); one that does takes `Exclusive` the same
      way.

- ✅ **SRV-48 One `CallContext` for who asked** — `wire_weaver::CallContext` tells every handler who asked: seq,
  priority, peer, trace, deadline and connection, in one `no_std` `Copy` value. In-process callers pass
  `CallContext::local()`, and the CLT-57 local trait takes it first and answers light call errors, so an API crate's
  `local` feature needs no `wire_weaver_client`. Peers come from SRV-46, trace and deadline on the wire from SRV-47; the
  trace of the current `tracing` span is open with SRV-47. Pointers: [The same API in
  process](docs/advanced/call_context.md#who-asked-callcontext), `examples/door_lock`.
- 📋 **SRV-33 Hub federation between PCs** · `v0.5.x` — Remote devices through another PC's hub, named `HOST/<key>`. The
  hub that owns the device decides who may connect, and the security design is reviewed before code. Steps: SRV-36 ssh
  (full access), SRV-37 principals and per-device rights, SRV-38 restricted ssh keys, SRV-39 the browser on localhost
  (TOOL-6), SRV-40 native hub-to-hub with pinned keys (Noise IK). No UDP and no transitive federation.
- 📋 **SRV-36 `ww hub attach` over ssh** · `v0.5.x` — `ww hub attach HOST` logs in once in the terminal (an ssh
  ControlMaster). The local hub then opens one `ssh HOST ww hub stdio` channel per tunnel and lists the remote devices
  as `HOST/<key>`. ssh authenticates, and the remote hub serves the channel as its own user. Tunnels are byte-spliced
  (the remote hub multiplexes), host names and remote keys are validated, and `ww hub detach` ends it.
- 📋 **SRV-37 Hub principals and per-device rights** · `v0.5.x` — The hub knows who is connected from what the OS, ssh or
  a key says, never from the client's own metadata. Glob rules in `~/.config/ww/hub_peers.toml` set what each principal
  may do per device: `observe`, `control`, `dfu`. `observe` admits reads and calls of `#[effect(read)]` items (API-58),
  through `claims::Target::access_seen`. The hub answers refused requests with `Forbidden` itself, filters the registry,
  keeps hub API methods local unless they are classified, and owns claims per principal.
- 📋 **SRV-38 Restricted ssh keys for the hub** · `v0.5.x` — An `authorized_keys` line with `restrict,command="ww hub
  stdio --peer NAME"` gives a key only the rights of `[peer.NAME]`. `ww hub allow --ssh` prints the line.
- 📋 **SRV-39 The hub for a browser on localhost** · `v0.5.x` — An HTTP and WebSocket listener on loopback only serves
  the TOOL-6 web GUI. It checks `Host` and `Origin`, exchanges a single-use launch token from `ww gui` in the URL
  fragment for a per-tab session token, and checks the peer's user on Linux and Windows.
- 💡 **SRV-40 Native hub-to-hub with pinned keys** — For PCs without ssh: TCP with Noise IK (`snow`, pure Rust), a static
  key per PC (`ww hub key`), and peers allowlisted by key and source address with SRV-37 rules. Built when a PC without
  ssh needs it.
- 💡 **SRV-14 FPGA server** · `v0.5.x`.
- 🧪 **SRV-44 Device serves waiting requests by priority** — `with_waiting` gives either server of `ww_device` a
  `waiting::RequestQueue` (feature `waiting`): the highest priority (CLT-50) is served first, one priority in order, and
  at most 16 requests in a row pass an older one. `SLOTS * (BYTES + 16) + 8` bytes of RAM. Open: the first check, and
  a run on a board. See [What goes first](docs/transport/can.md#what-goes-first), `wire_weaver_client`
  `can::tests::device_order`.
- 📋 **SRV-45 Hub queues by priority across clients** — The hub (SRV-29) forwards each client's requests in the order
  they came and flushes urgent ones at once (CLT-50). With several busy clients on one device, one client's urgent
  request can still wait behind another's batch in the device link's queue. Done looks like what waits there sorted by
  priority (with CLT-52).
- ✅ **SRV-51 Dispatcher arms: only what differs** · `v0.5` — Each arm of a `no_alloc` server's generated dispatcher
  keeps only what differs per resource and shares the reply path, with the same bytes (TEST-31) and handlers. A resource
  costs 86 B instead of 238 B on a Cortex-M0+ at `fw-z` (TEST-30; instructions per request: `just dispatch-budget`).
  Instructions rose 2-15 % at `z` until SRV-52. The dearer const-parameter case is SRV-55. Portwright was not measured
  again, as it didn't build against master (STD-101 drift). See
  `docs/nomicon/flash_dispatcher.md#dispatcher-arms-only-what-differs-srv-51`.
- ✅ **SRV-52 Dispatcher errors written in place** · `v0.5` — Dispatcher errors are written where they happen instead of
  being returned up the levels, with the same reply bytes (TEST-31) and handlers; it follows SRV-51. TEST-30 measures
  it. Instructions per request at `z` are 6-8 % below the baseline before SRV-51. See
  `docs/nomicon/flash_dispatcher.md#errors-written-in-place-srv-52`.
- ✅ **SRV-55 Type-erased reply paths** · `v0.5` — The shared reply paths of SRV-51 and SRV-52 are compiled once per
  server mode instead of once per value type, with the same bytes (TEST-31) and handlers; TEST-30 has the per-kind
  costs. Portwright shrinks from 332,184 to 314,972 B (release at `z`). See
  `docs/nomicon/flash_reply_paths.md#reply-paths-without-a-copy-per-type-srv-55`.

- 🚧 **SRV-56 No observe encoder without a row producer** — A firmware with a `+batched` property links the whole batch
  encoder even when it never produces a row. Measured on Portwright (portwright 61bca76, wire_weaver 753d5f7, release at
  `z`, text+data): 289,580 B with `meter-samples` off, 293,780 B with it on.

    - **Done: `observe_samples = false`.** A `ww_codegen!` argument, so the choice stays in the firmware that makes it
      and the shared API crate doesn't change. It links no batcher, outbox, scratch or `Series` encoder; `ObserveState`
      and `poll_properties` are those of an API without `+batched`. API hash, snapshot, introspection and `Batched::One`
      bytes stay the same (test `no_samples_keeps_the_api_and_the_bytes`). `Samples` is refused per entry with
      `ModeNotSupported`, and the rest of the request applies. Portwright with `meter-samples` off: 266,404 B, -23,176 B
      text+data, -3,392 B RAM, no `series::` or `ww_stream::batch::` symbol left, 136 B over the experiment below.
      TEST-30 has the kind: `docs/nomicon/flash_left_out.md#no-samples-no-encoder-srv-56`. Not run on a board.
    - **Open: `observe_rows = "uniform"`**, the second switch below.
    - **Cost with no producer.** With `meter-samples` off the firmware calls no sampler and has no cells, so no row can
      reach the encoder. Dropping `+batched` from `meter.reading` as an experiment gave 266,268 B: -23,312 B text+data,
      -3,392 B RAM, no `series::` symbol left. That experiment changes the slot's wire type, so the real switch keeps
      `Batched::One` and saves somewhat less.
    - **One caller, not two encoders.** Portwright's flash map lists `Scratch::encode_column::<MeterReading>` (5.5 KiB)
      and `PowerMeterRow::encode_column` (2.9 KiB) as two encoders. The second is the generated `LevelRow` match: it has
      the time column inlined and is the only caller of the first (one `bl` in the disassembly). `MeterReading` has no
      batched stream in Portwright, so there is one consumer and no second pass to share.
    - **Where the flash goes.** Each column type carries the column writer and the item-by-item fallback for rows
      whose tags change, each as a write copy and, until API-52 left it out, a count copy. Stubbing the fallback out
      as an experiment saved 12,332 B with `meter-samples` off and 11,732 B with it on. Without a fallback, rows with
      changing tags can't be encoded.
    - **Idea: the second switch.** `observe_rows = "uniform"` would write columns only: a batch with a tag change would
      be dropped and counted as missed, as a value that doesn't serialize is now. Not built; the Series encoders stay as
      they are.
    - **Not measured.** Instructions per row of `observe_rows`.
    - **Done: the image says so.** `ww_version::ImageFacts` is a field of `ww_link::DeviceInfo` outside the API hash,
      sent on every connection, also with introspection off and through the hub. `no_observe_samples` is its first
      field, and a generated server has `image_facts()` for `LinkConfig::new`. Later choices of an image append fields
      (a host knowing the codec of INT-16 before downloading, global lookup off of SRV-53). `wire_weaver_client` refuses
      `Samples` before sending (`Error::Unsupported`), so the generated and dynamic clients, `ww observe` and Python get
      the refusal. There is no wire break. It costs every image 256 B of flash in the server's link code that writes
      `DeviceInfo` (Portwright with `meter-samples`, release at `z`, portwright 7c97d27, wire_weaver 0543991: 291,508 ->
      291,764 B text+data); 112 B of it is the size slot that lets the record grow. The off image on the same base goes
      287,316 -> 264,404 B, and 65,396 -> 62,004 B RAM. Tests: `no_samples_is_refused_before_sending`,
      `image_facts_across_versions`, `image_facts_reach_a_client_through_the_hub`, corpus cases `device_info.*`. Docs:
      [Choices of one firmware image](docs/evolution/rules_api.md#choices-of-one-firmware-image).
    - **Known limit.** Without the facts (an older host or device) the refusal is the answer. Observers of one level
      merge into `Samples` if any asks for it, so a refused `Samples` also takes the property from another observer of
      the level that asked for a period. A device with no producer behaved the same before the switch, granting
      `Samples` and sending nothing; the refusal now says why. With the facts, the request never joins the merge.

- ✅ **SRV-53 Global trait paths without names in flash** · `v0.5` — `ww_global_trait_path` used to match the crate and
  trait names of every trait in the API as strings, with a version guard per arm: 862 B of code and 240 B of names in
  Portwright. As built:

    1. Without introspection, a device finds a `GlobalFull` trait by a 32-bit FNV-1a hash of crate id and trait name
      (`ww_global::trait_hash`), computed from the request. It looks the hash up in a const table, so no names sit in
      flash. A hash collision within one API is a `compile_error!` of codegen. `GlobalCompact` stays as it is.
      `ww_codegen!(.., global_paths = "compact")` serves compact ids only, `"none"` no global paths, and `"full"` both,
      whatever the introspection.
    2. With introspection (`introspect` on, with or without docs), the device has no global lookup at all, and a global
      path gets `TraitNotFound`. The client resolves a global path to an absolute one from the introspection data (first
      compatible match depth first, traits under resource arrays at index 0) and caches it per connection. On
      `TraitNotFound` for a `GlobalFull` path (a `traits_only` connection), it gets the introspection data once and asks
      again with the absolute path. Trait clients, `ww` commands and the hub work unchanged (`tests/cross_version`, the
      hub's clock sync). The reason: the bytes go to introspection itself, docs included, which is far more useful to
      users than a second way to address traits and makes "introspect with docs" affordable on tight MCUs.
    3. The hash path stays because it serves more than `ww_client_server` (point to point): a future mesh broadcast or
      multicast can't resolve per device and will address traits by these hashes.

    TEST-30 (`Globals*` kind) on a Cortex-M0+: servers with introspection are 120-156 B smaller at the floor; without
    it, one more global-path trait costs 80 B instead of 120 B at `fw-z` sync and 114 B instead of 131 B at `fw-3`, with
    no names in flash. Reply bytes are the same (TEST-31, golden servers on `global_paths = "full"`, a case for an
    incompatible version). Real firmware against master 512f59e (release `z`, text + data): Portwright 314,892 → 312,476
    B (−2,416), portwright_template 132,148 → 130,280 B (−1,868). Not measured: the instructions of a `GlobalFull`
    request (no QEMU on the PC). This item also fixed a compile error of an async server without introspection and only
    sync handlers. Idea for later: for mesh broadcast or multicast, the client could send the hash itself (a new
    `PathKind` variant), so the device hashes nothing and requests shrink. That is a wire change (`PathKind` is
    `final_structure`) and needs its own EVO item when mesh comes. See
    `docs/nomicon/flash_reply_paths.md#global-trait-paths-by-hash-srv-53`.

- ✅ **SRV-57 A host write marks an observed property changed** — The generated server calls `mark_changed_<name>()`
  after an observed `get_set` property's setter returns `SetResult::Set`, as after a `value_on_changed` write. A setter
  that forgets the call can't hide the host's own write from on-change observers, which made the EVO-28 bench's observe
  test flaky. A refused write marks nothing, and `ww api scaffold`'s setter stub says so. Test: `tests/observe`
  `host_write_marks_get_set_changed`.
- ✅ **SRV-60 Multi requests and counted streams behind features** — `ww_client_server` has two features, on with `std`
  and off in a firmware with `default-features = false`: `multi` (`MultiCall`/`MultiRead`/`MultiWrite`, `MultiIndex`,
  `MultiArgs`) and `streams` (`SinkWrite`, `StreamItem`, the `Ack`/`Resend`/`Query` sideband, cursors, codecs;
  `ww_stream` has its own `streams`). Plain streams, observe and introspection stay in every build; observe was measured
  and left in (96 B at the floor). The discriminants are written out, so a left-out kind reads as `#[future_version]
  Unknown(d)` (the derive reads a `#[cfg]`'d-out variant that way) and is answered `OperationNotSupported` at site 61
  (`REQUEST_KIND_UNKNOWN`). A server with `multi_req = true` or counted or reliable streams gets a compile error naming
  the feature. A one-method server at `fw-z` on a Cortex-M0+ shrinks 14238 → 12586 B, with about 12 % fewer instructions
  per plain request (8 % fewer cycles on the STM32H725); at `fw-3` it saves 2.9 KB, under 1 % in speed. Conformance
  cases: `client_server.request.multi_read`, `.sink_write`, `.sideband_ack`; `tests/lean_server` refuses them without
  the features. See `docs/serdes/code_size_hot_paths.md#request-kinds-a-firmware-leaves-out-multi-and-streams`.
- ✅ **SRV-62 Server of a keyed array** · `v0.5` — A `keyed!(flow by FlowKey)` companion (API-67) is served from its
  fixed level. Handlers `flow_index_of` and `get_flow_key` (a getter whatever the `property_model`) serve it, and the
  key array's indices come from the array's own `valid_indices_root_flow`. The generated code opens and closes the
  `keys` stream without a handler, and `stream_data_ser().flow_keys_send` (`_blocking`) announces a
  `ww_keyed::KeyEvent`. `ww api scaffold` prints the handlers, and an item named like a companion handler is refused.
  Flash of one `keyed!` (TEST-30, `qemu-flash-keyed` against `qemu-flash-arrayed`): 316 B on thumbv6m at `fw-z` sync;
  276-784 B on thumbv6m and thumbv7m at `fw-z` and `fw-3`, sync and `use_async`. Pointers: `tests/keyed` (blocking
  `no_alloc` and async servers: `index_of`, `key[i]`, a multi read of all keys, the `keys` stream),
  [docs](docs/api/keyed_arrays.md).
- ✅ **SRV-63 Handlers answer common errors beside the API's error** · `v0.5` — A handler of `fn x() -> Result<T, E>`
  returns `RpcResult<Result<T, wire_weaver::Error<'_, E>>>` (`Common(CommonError)` or `Api(E)`). One of a plain `fn x()
  -> T` returns `T` or `Result<T, CommonError<'_>>` through `wire_weaver::IntoOutput`. Properties return `GetResult<T,
  wire_weaver::Error<'_, E>>` / `SetResult<..>`, or `CommonError<'_>` without an error type (the `()` error is gone);
  stream opens and deferred `_send_return` work the same (STD-16). The dispatcher writes the API's `Err` as the `Result`
  in the value, and a common error as the error event `ErrorKind::Common` at the item's handler site; the `Ok` path adds
  no move. `ww api scaffold` prints the signatures, and the transform refuses `Result<T, CommonError>` and a property
  error type `CommonError`. Flash: see the `ww_client_server` changelog. Pointers: `docs/api/errors.md#common-errors`,
  `tests/common_error`, `tests/dispatch_golden`.
- ✅ **SRV-65 Shared handlers** · `v0.5` — `ww_codegen!(.., receiver_model = "status|sensors.*=shared")` marks items
  shared, in the pattern DSL of `handler_model`; every item is exclusive by default. Handlers that take `&self`: a
  shared method's handler, a shared readable property's getter, a key companion's `index_of` and `key`, and the
  `valid_indices_*` on their path. Setters, streams, sinks, observing and `const` items stay exclusive. The server then
  also gets `process_shared_bytes(&self, ..)` with only the shared items, and `is_shared(bytes)` says which entry a
  request goes to (never for seq 0). `process_request_from` and `process_shared_from` hand the connection's
  `CallContext` to handlers, and a host runtime (SRV-12) calls them through `wire_weaver::WireWeaverSharedApiBackend`.
  `ww api scaffold --receiver-model` writes the receivers. A server without a model is generated as before:
  `process_request_bytes` is the same code, and the new entries are generic over the event sink, so a firmware that
  doesn't call them doesn't link them (`just flash-budget` on thumbv6m, `fw-z` and `fw-3`, sync and `use_async`, prints
  the same bytes as master 6ff8717b). Pointers: `tests/shared_handlers` (blocking `no_alloc` and async allocating
  servers, every request through both entries, side-by-side calls, origins; a trybuild case for a `&mut self` handler of
  a shared item), [docs](docs/api/shared_handlers.md).
- ✅ **SRV-66 One dispatcher for every medium** — `process_bytes` of `WireWeaverAsyncApiBackend` and
  `WireWeaverApiBackend` takes a `wire_weaver::EventQueue` (`BlockingEventQueue` for the sync trait) over an
  `EventBuffer`, which keeps each deferred reply's priority, so a firmware compiles the dispatcher once whatever its
  media and a sync handler's urgent reply is flushed at once (SRV-42). The async server runs the dispatcher, pinned in
  place, in `EventBuffer::serve`: an event that doesn't fit what is left waits while the buffer goes to the medium, so a
  handler is held back by a slow medium and each event may take the whole buffer. The blocking server sends each event
  as it is written (`EventBuffer::with_blocking_sink`), into a sink that need not be `Send`. The backend's `Lock`
  (`NoopRawMutex` in thread mode, `CriticalSectionRawMutex` for a `Send` future, also on thumbv6m) guards only the
  queue's bookkeeping; `just queue-guard` fails when a thread-mode async firmware links a lock or a blocking sink. A
  message over the link's limit (`max_message_len`) is refused when sent, a module slot's reply is answered as
  `MountAnswer::Replied`. Flash (`qemu-media-*`, thumbv7m): a second medium costs 3024 B instead of 4112 B at `fw-z` and
  5032 B instead of 6092 B at `fw-3`; one medium grows 1176 B at `fw-z` and 2056 B at `fw-3`, mostly `serve`'s send path
  per medium (thumbv6m `fw-z`: 3308 B instead of 5352 B, one medium +1492 B). Sinks have one method,
  `send(SerializedEvent)`, which reads the priority. A large server (Portwright, thumbv6m `fw-z`): a second medium 3808
  B instead of 24424 B, one medium +1400 B; `calc.wasm` +928 B. Per request (`just dispatch-budget`, Cortex-M3 in QEMU):
  +15 instructions at `fw-z` and +14 at `fw-3` sync, +125 and +105 `use_async`; the futures 504 → 668 B (dispatcher 520
  B and `serve` around it), the serving task's frame 896 → 1128 B. Pointers:
  [docs](docs/api/methods.md#events-sent-while-a-request-is-served), `wire_weaver_client` `flush_e2e_tests`
  `deferred_reply_from_a_handler_keeps_its_priority`, `wire_weaver` `context` tests.
- 📋 **SRV-59 Marking an element's change from another task** — `ObserveSignal` (SRV-25) has a bit per observable
  property of the flat levels. A property of a level under resource arrays (API-63) is marked on the server with
  `mark_changed_<name>(index_chain)`, so an interrupt or another task can't mark it without the server state. Done looks
  like a lock-free mark that names the element: a small queue of chains, or a bit per element table the server hands
  out.
- 💡 **SRV-58 A server at an earlier revision of its root** — `ww_codegen!(.., server = true, revision = "w1.0")` would
  build firmware of an earlier revision from the current root. The resources added after it (`#[since]`) would be left
  out of dispatch and of the bundle, and the bundle's and the hello's wire would be that revision's. It is mostly for
  tests: a host driver's bench could simulate `w1.0` and `w2.0` devices without keeping the crates they were published
  from (EVO-42 keeps `thermo_api` 2.0.0 in `tests/thermo_api_old` for that). Real firmware rarely needs it, as an old
  line's maintenance firmware is built from its module at that line's newest revision. Fields and variants with a newer
  `#[since]` can't be left out of a Rust type, so such a type would be refused.
- ✅ **SRV-82 Global paths into a firmware's module** — A global trait path (`GlobalFull`, `GlobalCompact`) reaches a
  trait of a module served in process (SRV-81) without a heap, as `MountedTraits` does for backend processes (SRV-77).
  `ModuleSlot::load` reads the module's traits into a fixed table (`ModuleTraits`, the generated `has_global_trait`).
  Docs: `docs/advanced/module_slot.md`.
- 💡 **SRV-89 Persisted properties named by their settings slot** — A `persist` property would name its slot,
  `#[persist(UserSettings, slot = 0)]`, and codegen would write the glue `examples/settings/src/lib.rs` writes by hand
  today: the load at boot and the `changed_*` handler that writes the slot. The evolution checker would confirm that
  the property and the slot have the same type.

## Client / host side (`CLT`)

- ✅ **CLT-1 `std` client** — Async, blocking and promise flavors with prepared call objects; no `root()` call is
  needed.
- ✅ **CLT-2 Generic sans-IO event loop** — It runs over a `Transport`, with independent TX and RX flows.
- ✅ **CLT-3 USB transport** — It runs on nusb, takes endpoint addresses from descriptors, gives bulk transfers a
  lower priority and recycles vectors.
- ✅ **CLT-4 RTT transport** — It talks over a debug probe and takes the control block address from an ELF file.
- ✅ **CLT-5 WebSocket, UDP and in-process transports**.
- ✅ **CLT-6 `DynClient` and dynamic resources** — For APIs known only at run time.
- ✅ **CLT-7 Introspection cache** — Keyed by the API hash, with and without docs; the download has a timeout.
- ✅ **CLT-8 Compatibility check on connect** — When the API hash differs, each resource is checked against the
  device's introspection data.
- ✅ **CLT-9 Connection selectors** — Errors say clearly when no device is found, and `disconnect()` releases the
  transport.
- ✅ **CLT-24 One `?` per call** — A method returning `Result<T, E>` gives `Result<T, CallError<E>>` from calls,
  promises and property writes, so one `?` handles device and client errors alike. See
  `docs/api/methods.md#client-side`, `docs/api/errors.md`, `tests/methods`.
- ✅ **CLT-101 Promises on im_promise** — `call_promise`, `read_promise`, `write_promise` and the introspection
  download return an `im_promise::Promise`: the work runs on the connection's runtime
  (`Commander::set_promise_runtime`, by default the tokio runtime it was made on), the answer wakes the UI, dropping it
  cancels. Reads and property writes are tried again after a timeout or a busy device; calls only with
  `call_promise_as(Spec::command(..).idempotent())`. See `docs/api/methods.md#client-side`, `tests/methods`,
  `tests/properties`.
- ✅ **CLT-102 Promise client of a local trait** — `ww_codegen!(.., local_trait = "Name", promise_client =
  "NamePromises")` wraps an `Arc<dyn NameDyn>`, local or remote, so each function returns an `im_promise::Promise` (a
  stream a `Follow`, the open's value as its first item) run on the client's runtime with the caller's `CallContext`.
  Reads, `read` methods and property writes retry transient errors; other methods are sent once. A nested level is a
  sub-client from its accessor; `run` makes one promise of several calls. See `docs/advanced/in_process.md`,
  `crates/model/wire_weaver_core/src/codegen/promise_client.rs`, `tests/serve_trait/src/promise_tests.rs`.
- ✅ **CLT-25 `ww info` and `ww report`** · `v0.5` — `ww info` shows any device's firmware, board, ids, label and
  last reset, whatever its API version. `ww report` adds the counters, the stored `defmt` log and the crash's
  addresses named with the ELF, as one file a tester sends; it needs introspection data, because the log is a
  stream and its events carry the absolute path (CLT-23). See `ww_report`, `docs/std_library/device_contract.md`,
  `docs/cli_reference.md` (`ww elf add`), `tests/device_report`. Not yet: fetching the release archive by itself.
- ✅ **CLT-28 Observing properties on the host** · `v0.5.x` — Generated std clients observe `+observe` properties
  per trait level or per property, with typed settings and a latest-value cache, and all observers of a level share
  one device subscription that resumes after a reconnect. A device whose API model predates API-38 gives
  `Error::Unsupported`; levels under resource arrays are observed per element (API-63). See
  `docs/advanced/observe_levels.md`, `tests/observe`, `observe_e2e_tests`.
- ✅ **CLT-29 `Series<T>` in introspection and dynamic clients** · `v0.5.x` — A dynamic client, `ww` and Python read
  and write `Series<T>` from introspection data alone, with the typed codec's bytes, and Python also decodes numpy
  columns; a constant column costs no bytes. Dynamic equals typed on the design's examples and on generated and
  fuzzed series. See
  `docs/serdes/series.md#reading-it-without-the-type`, `docs/python.md`, fuzz target `series-dynamic`,
  `tests/series`, `wire_weaver_py/tests/test_offline.py`.
- ✅ **CLT-31 Quantities in dynamic clients, `ww` and Python** · `v0.5.x` — A `ww_si::Quantity<U>` (ww_si 0.2 and
  later) is recognized from introspection data alone, so `ww` prints it with its symbol (`3300 mV`) and Python gives
  a `ww.Quantity` that writes from a quantity or a plain number. Types are still named by their definitions
  (`Timed<Quantity<Ampere>>`); alias names need ww_self type aliases. See `docs/std_library/units_in_tools.md`,
  `tests/quantities`, `wire_weaver_py/tests`.
- ✅ **CLT-66 Unit references through the API model** · `v0.5` — The dynamic client, `ww`, the tap decoder and
  Python resolve a unit reference (`SIExpr::Ref`, exact_units UNIT-7) through the API's own unit table, then
  `ww_si`'s, and write the API's units back by reference. The `Rpm` units of two API crates stay two units. See
  `docs/std_library/units_by_reference.md`, `tests/quantities` `two_crates_rpm_by_reference`, `tests/fan_api`.
- ✅ **CLT-30 Link setup budget per transport** · `v0.5.x` — Each transport has its own link setup timeout (RTT
  10 s, in-process 250 ms, the others 1 s), so a connect through a debug probe gets the time it needs; retries
  back off from 1/20 of it up to 1/4. `ClientConfig::link_setup_timeout()`, `ww --link-setup-timeout-ms`,
  `WW_LINK_SETUP_TIMEOUT_MS` and ww.toml override it, also the 2 s a local socket or the hub has to answer the
  preamble (`local_socket` tests); on a J-Link with an STM32G0, TR-13 broke RTT connects, not
  the old 250 ms budget. See `docs/transport/keep_trying.md`, `crates/host/wire_weaver_client/src/event_loop/transport.rs`.
- 🚧 **CLT-56 Client in a browser page** — `wire_weaver_client` on `wasm32-unknown-unknown` over the page's own WebSocket.
  - Built with `--no-default-features --features ws,clock_sync`; with `byte_stream`, also over a stream the page opens
    (`ClientConfig::stream`), such as an iroh one. Time, sleeps and tasks come from `rt`: tokio's on a
    PC, `performance.now()`, `setTimeout` and the page's event loop in a browser.
  - A page has no blocking calls, no discovery, no hub and no lock files; `connect_blocking()` answers an error.
  - A page's timers fire about once a second in a hidden tab: sleeps end late there, never early.
  - Pointers: [Docs](docs/transport/websocket.md#from-a-browser-page), `crates/host/wire_weaver_client/src/rt/`, `ws_web.rs`.
  - `just check-wasm` builds it for wasm32, also in CI. Left: a test in a real browser.
- 🚧 **CLT-57 Local trait: one call site, local or remote** — `ww_codegen!(crate :: Api, local_trait = "Name")`
  emits the API as an async Rust trait with owned types, every result a `Result` with the errors of
  `wire_weaver::call` (SRV-48), plus a `NameDyn` companion for trait objects. The std client implements it
  (`impl_local_trait = ".."`), and so can a plain struct with `async fn`s, so one generic call site runs against a
  local implementation (no server, no serialization) or a remote device. Every function takes the caller's
  `cx: &CallContext` first (SRV-48 call-context), so a server forwards who asked with `cx.call()`. The API crate's
  `local` feature needs `wire_weaver` with `std` only, not `wire_weaver_client`. Methods, property reads and writes,
  observing, plain streams (`ItemStream<T>`, with the open's value beside it) and sinks (`ItemSource<T>`, CLT-76) are
  done at every nested level and in resource and keyed arrays (CLT-58). See `examples/door_lock`, `tests/methods`
  `local_trait_on_the_client`, `tests/local_socket` (every kind of item from another process), [The same API in
  process](docs/advanced/in_process.md). Missing, with a possible mapping:
    - Counted, reliable and batched streams are in the trait (CLT-77), and `serve_trait` serves them (CLT-89).
    - Server side: SRV-49's `serve_trait` generates the handlers of a std server that forward to one
      implementation. no_std and no_alloc servers keep their handlers, because the trait's owned types and boxed
      futures don't fit firmware.
    - Observing: one element of an array (CLT-119), and the rate, budget and `Samples` mode (CLT-120).
    - Naming: the doc-only trait rustdoc shows has the `#[ww_trait]` name. With `std`, the doc trait could become
      this trait, so `impl DoorLockApi for LocalDoorLock` reads as the API itself.

    Follow-ups: SRV-48 (errors and the caller's context), SRV-49 (the forwarding server), CLT-58 (levels, arrays,
    observing), SRV-46 (peer identity).
- 📋 **CLT-119 Local trait: observe one element of an array** — An array of `+observe` properties has no
  `observe_<name>` in the local trait, because the client observes all elements in one table. The trait gets
  `observe_<name>(cx, index)`, a stream of that element's changes, and `serve_trait` watches it per element.
- 📋 **CLT-120 Local trait: options of observing** — `observe_<name>` gives each change only. A caller also names a rate,
  a budget, or the `Samples` mode with its times, as `client.<name>().observe()` takes them, and `serve_trait` serves
  them.
- ✅ **CLT-87 Local trait for mount slots** — A slot is `<slot>(cx)` in its parent's local trait, a
  `wire_weaver::slot::SlotView`: presence, its changes, the mounted API's model, and requests by path with bytes
  (`by_path::ByPath`). `mounts!` arrays get `<array>_valid_indices`, the keyed functions and `<array>_by`. Backends:
  a `Commander`, the client's `MountView`, and `MountCell`, which a program fills and empties. Behind `Authorized` the
  view asks the hook with the mounted API's items and effects, as SRV-79's front does. Counted and reliable streams by
  path came with CLT-88; slot handlers of `serve_trait` are SRV-96. Pointers:
  [docs](docs/advanced/in_process_levels.md#mount-slots), `tests/mounts` (`local_trait`).
- ✅ **CLT-94 A device chosen by its API** · `v0.5` — A generated client takes only a USB device that reports its API,
  whatever else has the same VID:PID. Several matches are `Error::AmbiguousDeviceChoice` with each device once, and
  `ClientConfig::only` connects to the one a program's user chose. Pointers: `wire_weaver_client` `selection.rs`,
  [USB](docs/transport/usb.md#host-side).
- ✅ **CLT-93 Typed common-error details in every client** · `v0.5` — The dynamic client, `ww call`, Python and a
  multi-request's items print a typed detail's doc line, decoded with the device bundle's (or a mounted bundle's)
  detail type; `wire_weaver::call::CallError` carries the rendered text (`CommonCall`). `ww api tree` names the
  type, Python's `RemoteError.common` holds the value. Pointers: `tests/common_detail`.
- ✅ **CLT-88 Counted and reliable streams by path** — `PathOp::Open` of a counted or reliable stream answers
  `PathAnswer::Positioned`: the session, values at their positions and gaps, values as bytes. `PathOp::Resume` and
  `SlotView::resume` continue it from a cursor. The same from `PlantByPath`, a `Commander` and a mount slot's view;
  batched streams item by item (CLT-89). Pointers: [docs](docs/advanced/in_process_levels.md#mount-slots), `tests/serve_trait`
  (`feed_tests`).
- ✅ **CLT-89 Batched streams served from a local trait** — `serve_trait` generates the handlers of batched streams:
  the trait's items go out in batches as a device's batcher packs them, sealed when full, at the host's max age or
  at a gap, by `Serves::batch_limits`. By path, the trait's dispatch and a `Commander` give the items one by one, a
  timed one as its `Timed` value. Pointers: [docs](docs/advanced/serve_trait.md#batched-streams), `tests/serve_trait`
  (`batched_tests`).
- ✅ **CLT-90 Local trait by path with bytes** — The API crate of a root trait `Plant` gets `PlantByPath<T>`, a
  `by_path::ByPath` over any implementor, `Authorized` included: methods, property reads and writes, streams,
  sinks (each item as its bytes), valid indices, `keyed!` companions and requests into mount slots, with the bytes
  the wire carries. A caller with
  argument bytes (Scopewright's MCP face, `ww_json`) needs no in-memory server. Pointers:
  [docs](docs/advanced/in_process_levels.md#the-whole-api-by-path), `tests/serve_trait` (`by_path_tests`).
- ✅ **CLT-111 Observing properties by path** — `PathOp::Observe` observes properties of a trait level by path, a mode
  each. Its answer yields values with their device times, the samples of a `+batched` property one by one, and why it
  ended. `by_path::observable` lists what a level offers. The same on a `Commander`, `PlantByPath` and a mount slot's
  view, also through the hub, sharing the level's one subscription (CLT-28). Arrays of properties and `Samples` of a
  local implementation are refused. Pointers: [docs](docs/advanced/in_process_levels.md#observing-by-path),
  `tests/serve_trait` (`observe_path_tests`), `tests/observe_arrays`, `tests/observe_batched` (`by_path`), `tests/mounts`
  (`observe_path`).
- ✅ **CLT-114 Typed errors of writes by path** — A write by path that a device refuses with the property's own error
  answers `Result<(), E>` bytes, as a call does, from a `Commander`, `PlantByPath` and a mount slot's view, also
  through the hub. `PathAnswer::into_written` tells done from refused, `by_path::write_error` gives the error type.
  Transport and common errors stay an `Err`, and so does a refusal without the API's model. Pointers:
  [docs](docs/advanced/in_process_levels.md#the-whole-api-by-path), `tests/serve_trait` (`by_path_tests`),
  `tests/mounts` (`refused_write`), `tests/hub`.
- ✅ **CLT-109 A client's buffers follow its messages** — `TxOwned` and `FramedRxOwned` of `ww_framer` and the link
  messages' scratch start at 4 KiB at most, grow up to the message limit with the bytes they take, and are small again
  after a run of small messages. A length in a head allocates nothing, and slots of a `CanBus` grow together. What is
  too long is decided by the limits alone, as before; borrowed framers (firmware) are unchanged. The server side is
  SRV-107. Pointers: `ww_framer` (`owned`), `wire_weaver_client` (`event_loop/core/tx`), `tests/connection_memory`.
- 📋 **CLT-105 `connect_keep_trying()` without a wait on its caller's thread** — It makes the client at once, so it
  waits for the client's own API (a learned record or snapshots) on the caller's thread: a tokio worker when called
  from a task. Done means the client starts with the API pending and learns it on the blocking pool, as `connect()`
  does (CLT-104).
- 📋 **CLT-91 Property write errors by path from a client** — A `Commander` by path answers a property's write
  error (the wire's `UserBytes`) as `ErrorKind::Internal`, without its bytes, where `PlantByPath` answers
  `Result<(), E>`. Done looks like the client's raw write answering the same `Result<(), E>` bytes, built from the
  model's error type.
- ✅ **CLT-58 Local trait for nested levels and arrays** — One trait per nested level, resource and keyed arrays by
  index, and `+observe` properties as `observe_<name>`, an `ItemStream` of the value now and each change; the client,
  plain implementations, `Authorized` and SRV-49's server all take them. A level names its trait with
  `#[ww_trait(local = "Name")]` and is reached by an accessor of its parent; arrays take the index first and have
  `<array>_valid_indices`, keyed arrays `<array>_index_of`, `<array>_key`, `<array>_keys` and `<array>_by`. A served
  trait opens a watch on `observe_<name>` when a host starts observing and sends the value read at each change.
  Sinks are in the trait too (CLT-76), mount slots as views (CLT-87), counted, reliable and batched streams with
  their positions (CLT-77). Arrays of `+observe` properties stay client-only, with the reason in the docs;
  `impl_local_trait` on a shared sub-level client is CLT-86. Pointers:
  [docs](docs/advanced/in_process.md#observing-a-property), [levels](docs/advanced/in_process_levels.md),
  `tests/serve_trait` (`levels`), `examples/door_lock`.
- ✅ **CLT-76 Sinks in the local trait** — A plain or credit sink is a trait function taking `items: ItemSource<T>`,
  a stream the implementation reads; how fast it reads is the flow control. The client writes the items to the
  device's sink, a local implementation gets the caller's stream, and SRV-49's server runs the function per session
  fed by the host's writes, holding the connection (plain) or the host's credit (credit) while it doesn't read.
  `Authorized` asks the call as an open and each item as a write carrying it, as a server does (SRV-93).
  Pointers: [docs](docs/advanced/in_process.md#writing-to-a-sink), [served](docs/advanced/serve_trait.md#sinks),
  [authorized](docs/advanced/service_access.md), `tests/serve_trait`.
- ✅ **CLT-77 Local trait: counted, reliable and batched streams** — A counted or reliable stream is in the local
  trait as `<name>`, which opens a session, and `<name>_resume(cx, cursor)`, which continues one; both give an
  `ItemStream` of `wire_weaver::stream::Positioned` items (session, item with position and run, gap, end of the
  backfill). A plain implementation keeps what it can replay; the client and SRV-49's server take them, the server
  answering `Resend` and the status from the pump's position. A batched stream gives its items, `Timed` when timed.
  Pointers: [docs](docs/advanced/in_process.md#counted-and-reliable-streams), `tests/serve_trait` (`feed`).
- ✅ **CLT-72 Client of a keyed array** · `v0.5` — `device.flow_by(&key)` gives a keyed array element's client by
  its key (API-67), through a key cache shared by the connection's clones; `ww`, dynamic client and Python paths
  take keys too (`flow[FlowKey { .. }].packets`, `dev.flow[key]`). Partial keys are CLT-73. Tests: `tests/keyed`,
  `wire_weaver_py/tests/test_keyed.py`. [Docs](docs/api/keyed_arrays.md#keyed-arrays-on-the-client).
- ✅ **CLT-55 Large messages** — The message size limit is set in `ClientConfig` and agreed at link setup, servers
  with `no_alloc = false` grow their reply buffers, and the docs show how to return result sets bigger than a
  message. Each connection keeps the host API version and the client app version for skew checks. See
  `docs/api/large_messages.md`, `tests/large_messages`.
- 📋 **CLT-71 `Scaled` as a quantity in the dynamic client** — `ww` and Python show and take a `ww_si::Scaled<U, T>`
  (STD-116) as the struct `{ value, scale: { num, den, pow2 } }`. Done means it reads as a `DynQuantity`, with its
  unit from the type and its `RunScale` as the prefix, so `ww` and Python show `154112·1/15360 s` and convert it
  like a `Fixed`. Writing one from a quantity picks the device's current scale or refuses.
- 💡 **CLT-73 Partial keys in paths** — `flow[{proto: Tcp, ..}]` in `ww`, dynamic client and Python paths would
  select the elements whose key matches the given fields, found by the `key[]` multi read or the `keys` stream,
  instead of one full key (CLT-72). It needs a rule for several matches: all of them for `ww stream`, an error where
  one element is expected.
- ✅ **CLT-74 Python module as a library and a wheel** · `v0.5` — `wire_weaver_py` is a library crate that fills the
  `wire_weaver._wire_weaver` module, and the wheel is the `cdylib` crate `wire_weaver_wheel` in vhrdtech/ww_tools.
  [Docs](docs/python.md#installation).
- 📋 **CLT-86 Local trait on a shared sub-level client** — `impl_local_trait` doesn't implement a level's trait on a
  client whose level is a shared sub-level client (CLT-68), so a call site generic over the trait can't reach that
  level through the client. Done means the shared client implements the level's trait as the other level structs do,
  checked in a test with a stdlib-like trait shared by two lines.
- 🚧 **CLT-10 Trait calls that work on any device** · `v0.5` — Serial, user label and a CLI that work with all
  devices. Done: `ww list` with filters, USB interface string metadata, and global trait calls on any device whatever
  its API version: `ClientConfig::traits_only()`, `DynClient::global_attachment()` (served through API-20,
  `tests/cross_version`), `ww dfu reboot`, `ww counters` (STD-25) and `ww info` / `ww report` (CLT-25). Missing: CLI
  commands for the other `ww_stdlib` traits (GPIO, UART, ...).
- 📋 **CLT-11 Typed property handles** · `v0.5` — `RwProperty`/`RoProperty`/`WoProperty`, so that
  `.prop_name().read()`, `.prepare_write(1).blocking()` and `.asynch().await` work.
- 📋 **CLT-12 Stream receive timeout** · `v0.5` — A receive timeout on a stream, and a beat timeout between updates.
- 🔍 **CLT-13 Typed attachments with `TraitMarker`** · `v0.5` — Trait attachments exist (`Attachment`,
  `examples/all_gpio`). Check whether a typed marker is still wanted.
- ✅ **CLT-127 Streams in firmware's client** · `v0.5.x` — The async `client = "embedded"` opens a stream into a `static`
  `Stream`: a ring whose size is a const parameter. A full ring drops the newest item, and the reader hears at that
  place how much is missing. A dropped reader closes the stream. After a reconnect the loop opens it again by itself:
  a counted or reliable stream goes on at its position, or says what was lost. The ring is the window of a reliable
  stream. For a board that always ends the stream, it is opened again once in 500 ms at most. Left out: batched items
  (CLT-132) and the blocking client (CLT-131). See `docs/advanced/board_calls_board.md`, `ww_device::client::Stream`,
  `tests/client_routes`, `just fuzz-client-routes`.
- ✅ **CLT-128 Observed properties in firmware's client** · `v0.5.x` — `observe_<property>` keeps the newest value in a
  `static` `Observed` cell: a value the task did not take is replaced. A task waits for a change or reads the last
  value, which says whether the link is up. `sample_<property>` takes every sample, in batches, through a ring that drops
  the newest and counts it. Both open again after a reconnect. See `docs/advanced/board_calls_board.md`,
  `ww_device::client::observe`, `tests/client_routes`.
- ✅ **CLT-129 Credit sinks in firmware's client** · `v0.5.x` — A sink sends within the credit of the device and keeps
  what is not acknowledged in a `SinkStore`: a `Vec` on a PC, a `static` ring in firmware (`Sink`), or a function that
  reads the bytes again from flash (`SinkFrom`), so that an image needs no copy in RAM. After a reconnect it goes on at
  the device's position. A plain sink, which nothing acknowledges, can send its last item twice after a lost link. See
  `docs/advanced/board_calls_board.md`, `ww_device::client::sink`, `tests/client_routes`.
- ✅ **CLT-130 Node of a bus that calls others** · `v0.5.x` — `client = "embedded_bus"` generates what a node asks of
  others: a call, read, write or `write_each` to a role, a group or one node, a publication and a sync point.
  `collect` gives each node's answer, error or silence, and says how many answers had no place. A node's info is read
  once before its first answer counts, again after its API hash changed; one built for another line of the bus API is
  told apart. `Published` keeps the newest value each node publishes. All state is in a `static` `BusCaller`, sized by
  const parameters. `Published` leaves out only nodes known to run another API. Left out: requests with a time,
  repeated ones, and the blocking server (CLT-131). See `docs/advanced/board_calls_board.md`,
  `ww_device::chorus::caller`, `ww_chorus::caller`, `tests/chorus`, `just fuzz-bus-caller`.
- 📋 **CLT-131 Streams, sinks and bus calls on the blocking client** · `v0.5.x` — The blocking client of firmware opens
  no stream, observes nothing, opens no sink, and a node on `blocking::Server` can't ask others. Done means each works
  in a super loop without `async`, with the types of the async client.
- 📋 **CLT-132 Batched streams in firmware's client** · `v0.5.x` — A stream with batched or compressed items has no
  method in `client = "embedded"`. Done means its items are unpacked one by one into the ring, in bounded RAM.
- 📋 **CLT-135 The client tells a device restart from a link gap** · `v0.5.x` — `DeviceInfo` has nothing that changes
  with each start, so after any reconnect a commit through a mount view answers `StagedLost`, and the program stages its
  values again though the device may still have them. Done: the link setup carries a value of the device's boot, and a
  short gap without a restart loses nothing. Pointers: `wire_weaver_client` `client/mount_tags.rs`, SRV-129.
- 📋 **CLT-136 Introspection data is asked for with a seq** · `v0.5.x` — the client asks with seq 0, so it can't tell the
  `Close` after the data from one that ends an observed level at the same path. A program that gives up a slow download
  can lose the level it observes there. Done: the request has a seq, each chunk extends its timeout, and a `Close` with
  that seq ends no level. Pointers: `send_introspect`, `event_loop/rx_dispatcher.rs`, API-63.
- ✅ **CLT-137 A renamed resource found by its oldest name** · `v0.5.x` — `DynResource::child` takes the current name
  first, then the identity name of a `#[moved_from]` rename (INT-17) in the same trait, so names stored in files, such
  as panels, still work. Names in between are not in the model. Also in `ww` and Python. Pointers:
  `ApiLevelOwned::item_named`, `tests/thermo` `every_line_dynamically`.
- 🚧 **CLT-14 `no_std` client** · `v0.5.x` — A client for firmware, without `std` or an allocator, that writes into
  buffers the caller gives. First users: a bootloader, and nodes on a CAN bus that call each other (TR-6, TR-28). Done:
  the description of the requests it is built on (CLT-117), the host side of a link and the request table, shared with
  the PC (CLT-118), and the blocking client, `client = "embedded", use_async = false`: calls, property reads and writes
  over any `PacketSink`, UART included, with the bytes of the PC's client. With `use_async = true` each call is a
  future: requests and answers lie in a `static` `Peer`, a dropped call frees its slot, `Client` is the loop of a board
  that only calls, and `Server::with_peers` that of one that is called too. Streams, observed
  properties, sinks and bus calls work in the async client (CLT-127 to CLT-130). Missing: these in the blocking client
  (CLT-131), batched streams (CLT-132), keyed arrays and mounts. Pointers: `ww_device::client`, `tests/embedded_client`, `tests/board_peers`,
  `examples/boot_loader`, `just client-budget`, which fails when a client outgrows its flash limit.
- ✅ **CLT-15 Multi read/write/call** · `v0.5.x` — Servers with `multi_req = true` answer a multi read, call or
  write per index, and clients send one as a tuple, across an array's indices or through `DynResource`. Deferred
  methods inside a multi request are refused with `OperationNotSupported`. See `docs/api/multi_requests.md`,
  `tests/multi_req`, `tests/properties`, `tests/methods`, `tests/dynamic`.
- 📋 **CLT-32 Generic definitions from another revision by the evolution rules** · `v0.5.x` — A definition a device
  leaves out can differ from the host's snapshot when an unpublished crate changed without a bump. The client finds
  it in the definition cache and compares it by the evolution rules, but only when it is not generic. For an
  instance of a generic definition (`ww_si::Quantity<U>`, `Timed<T>`), `check_instances` compares identity and
  signature only, so a docs-only change reads as incompatible. Done means the two generic definitions are compared
  field by field with the arguments substituted. The `wire_weaver_client` tests `compat::tests::other_revision` use
  the marker `units::Volt` (STD-38).
- ✅ **CLT-34 STM32 system bootloader (ROM DFU) as an updater** — `stm32_dfu_host` (`ww_stm32_dfu`) flashes an STM32
  through its ROM DFU bootloader: it erases only the sectors an ELF or binary touches, verifies by reading back and
  jumps to the firmware. ww_stdlib's `ww_boot_rom::stm32_dfu_update()` and `ww dfu stm32 list/info/flash` follow
  the device from the app into the bootloader and back, tested on `SimStm32Dfu` under the `tests/follow_reboot`
  harness. See `docs/advanced/follow_reboot.md`. The crate stays here until it has its own repository; ww_stdlib
  takes it by git.
    - The crate stands alone, library first, to move to its own repository like `picoboot_host`. `dfu-core` /
      `dfu-nusb` don't fit: they own the download loop and have no upload for a read-back verify, no sans-IO
      boundary for a simulated device and no say over the seconds a 128 KB erase takes.
    - Chip facts: AN2606 Rev 70 §59 puts the H72x ROM DFU on PA11/PA12 USB FS with HSI48+CRS (no HSE), BL ID 0x93,
      start 0x1FF09800; ES0491 2.2.5 says USB DFU is dead under RDP level 1. It writes in 32 B flash words padded
      with `0xFF`.
    - A real H725 (B135 rev B) has the ROM serial `rom_serial` (UID 000F0009 34315102 34363338, serial
      344533413431) and version byte 0x93 (V9.3) at 0x1FF1E7FE. Only V9.1/V9.2 lock PWR_CR3 (AN2606 Table 134), and
      `flash` says "unplug and replug" for them. "Get commands" answers 0x00 first (the command's code, no
      version), and 220 KB are erased, written and verified in 7.7 s. "Leave" jumps with the ROM's clocks and USB
      still on, so the firmware must reset first (B135 does).

    Missing: option bytes / OTP alt settings are listed but not written.
- 📋 **CLT-16 Verify the hash of a cached API bundle** · `v0.5.x` — In `crates/host/wire_weaver_client/src/local_registry.rs`.
- 📋 **CLT-17 Reliable requests over unreliable media** · `v0.5.x` — A second, non-increasing seq number guards
  against a lost reply for a request that was executed, where executing twice is not OK. It matters for UDP.
- 🔍 **CLT-18 Backpressure** — Commands go through a bounded channel (`ClientConfig::cmd_queue_size`), so user code
  should block or yield when the queue is full; tests for it are missing. A request sent while every request id is
  in flight waits for one. Flow control towards the device for sinks is API-28 credit-sinks.
- 📋 **CLT-19 Connection priority in the client config** — A `TODO` in `config.rs`.
- 📋 **CLT-20 Bound check of generated byte sink writes** · `v0.5.x` — A generated client sends a
  `sink!(x: MaxLen<RefVec<'i, u8>, N>)` write as raw bytes without a length check, and the device rejects a longer
  one (`ArgsDesFailed`). Done means the generated client checks before sending, as the dynamic client and Python
  already do.
- 🚧 **CLT-21 Follow a device across a reboot into other firmware** — For DFU (`ww_dfu`
  `BootControl::reboot(Updater)`), the client reconnects to the same device by serial number, whatever answers
  there, with a timeout. Done for USB: `wire_weaver_client::follow` waits for a serial number and tells what came
  back by a matcher (`follow::usb_match`, `follow::is_wire_weaver`), so the client knows no boot ROM and links no
  flasher. The boot ROMs live in ww_stdlib's `ww_boot_rom`: the RP2350 / RP2040 one (`rp2_update()`, `ww dfu rp`)
  and the STM32 one (CLT-34). `tests/follow_reboot` is the harness: a simulated device whose updater is any
  `SimUpdater`, a plain loader in this repository's tests, `SimRp2350` and `SimStm32Dfu` in `ww_boot_rom`'s
  (`docs/advanced/follow_reboot.md`). The PICOBOOT host is its own repository,
  [picoboot_host](https://github.com/vhrdtech/picoboot_host), taken by git until it is on crates.io; the crates.io
  `picoboot` 0.3.0 crate has no sans-IO boundary, no UF2 handling, no flash and verify and no `GET_INFO`.
  `ww dfu rp flash` takes a UF2, an ELF (by its `PT_LOAD` segments, no `objcopy`/`elf2uf2` needed) or a raw
  binary. Missing: a run against a Pico 2 / rePort; RTT (another control block: a second ELF or a
  RAM scan) and UDP / WebSocket (the port may change). Asking for the reboot from the CLI needs CLT-10.
- 📋 **CLT-22 One `Sink::send` for borrowed and owned items** — Owned types (`FooOwned`) implement only
  `SerializeShrinkWrapOwned`, so they go through `send_owned`. Done means one `send` for both (a sink item trait, or
  the derive implementing both), with `send_owned` dropped.
- 🚧 **CLT-23 Stream positions, gaps and resume on the host** · `v0.5` — Done: `PositionedStream` with
  `StreamEvent::Item` / `Gap` / `Resumed` / `BackfillDone` / `Disconnected`, live and backfill runs, `split()`,
  `StreamStats`, `AckMode::OnReceive` / `Explicit` and cursors, opened by `Commander::prepare_stream_open` /
  `prepare_stream_resume`. Every stream's queue is bounded (`ClientConfig::stream_queue_bytes`); plain streams
  report `RawStreamEvent::Dropped`. After `disconnect().keep_streams()` streams wait until
  `Commander::resume_streams()`. Generated clients (`tests/streams_reliable`, API-31), `DynPositionedStream` and the
  Python `PositionedStream` open streams through it with the stream function's arguments and result, plain ones with
  `DynResource::stream_with` and Python's `Stream`. Tested end to
  end against a hand-written device: S4 host stuck, S6 host restart, resume after a reconnect
  (`crates/host/wire_weaver_client/src/event_loop/stream_e2e_tests.rs`). See `docs/advanced/lossless_host.md`,
  `docs/python.md`. Every opener takes a global trait path too: it waits for the absolute one, which events carry
  (`GlobalPaths::absolute`). Missing: the reconnect itself (EX-10), lossy-medium scenarios (TEST-19).
- ✅ **CLT-47 `ww` plugins** · `v0.5.x` — `ww NAME` runs a `ww-NAME` plugin from PATH, as `cargo` does, with the
  device selection and completion passed through, and `wire_weaver_cli::plugin` is the plugin API. `ww dfu flash`
  runs `ww-chunky flash`, so `wire_weaver_cli` installs alone with
  `cargo install --git https://github.com/vhrdtech/wire_weaver wire_weaver_cli --locked`. See
  `docs/reference/cli/plugins.md`; `just check-clean-clone` of vhrdtech/ww_tools builds `ww` from a fresh clone.
- 🚧 **CLT-33 `ww dfu flash`: updates of a chunky device** — `ww dfu flash <ELF|sealed image|bin>`, `status`,
  `confirm` and `revert` run on chunky_mcu_updater's host library `chunky_ww_host` (NET-2). They are
  `ww chunky flash` of its `chunky_ww_cli` (`chunky_ww_cli/src/commands.rs`), linked into `ww` (TOOL-39) or run as
  the `ww-chunky` plugin (CLT-47); `ww dfu status | confirm | revert` also run in `wire_weaver_cli/src/cmd/dfu.rs`.
  `flash` seals the image for the device (product and seal scheme from `NodeInfo`, STD-12), plans a delta and sends
  the steps pipelined up to `StageLimits::in_flight` (`PreparedCall::send` → `PendingCall`). It then reboots into
  the trial, follows the device by serial number and waits for its confirm or revert. `reboot --into updater` on an
  A/B app that takes updates itself says it goes to the boot ROM (`ww dfu stm32`, CLT-34). Tested end to end in
  chunky_mcu_updater (`chunky_ww_host/tests/e2e.rs`: simulated USB HS, delta, full image, lost reply, re-plan,
  revert). Open: a run on hardware (B135, HW-5 there), the version from the ELF, a CLI-level test.
- ✅ **CLT-41 Client metadata** · `v0.5.x` — The device learns who connects (program, version, kind, user, host,
  purpose) from `ww_link::ClientMeta`, a wire-compatible field of `LinkSetup` (conformance cases `link_setup.*`);
  the library finds the defaults without new C dependencies, and the hub (SRV-13) and the holder lock files
  (CLT-38) use it. See `docs/advanced/hub_captures.md`. Tested on Linux;
  the macOS and Windows parent-process detection compiles by inspection only.
- 🧪 **CLT-50 Request priority** · `v0.5.x` — Every request carries a 3-bit priority (`wire_weaver::Priority` 0..=7
  as CAN and Cyphal carry, `NORMAL` = 2 by default, `URGENT` = 4; wire changes EVO-14 and EVO-76). By default a frame
  goes out when it is full or when the device's accumulation window is over (CLT-53), on both ends; an urgent
  request (4 and up) and its reply, immediate or deferred (SRV-42), are flushed at once. This replaces the lone
  request/reply fast paths (CLT-37, TR-12's reply flush), whose latency depended on what else was queued. Set it with
  `.priority(p)` / `.urgent()` on prepared calls, reads, writes and stream opens, or `ClientConfig::default_priority`;
  a multi request (CLT-15) takes its items' highest. Through the hub (SRV-29) the priority stays as sent, and the
  hub flushes an urgent request at once too. Docs: `docs/advanced/framer.md#latency`; tests
  `wire_weaver_client` `flush_e2e_tests`, `ww_device` `async_server::replies_flushed_by_priority`, `tests/hub`
  `urgent_call_through_the_hub_goes_at_once`. On hardware: re-measure the rePort B200A round trips; scratch fixes
  took an immediate call from 2.69 to 0.54 ms p50 and a deferred `i2c_read` from 5.3 to 2.3 ms.
- 🧪 **CLT-53 Accumulation window that costs no more than itself** · `v0.5.x` — The tx task waits for the window on
  a fine timer (`event_loop/fine_timer.rs`), within tens of µs of the deadline. `tokio::time::sleep_until` rounds up
  to whole milliseconds, so a 1 ms window (rePort B200A, `UsbTimings::fs_higher_speed`) costs about 2.2 ms per
  request with it. On hardware: part of CLT-50's re-measure.
- ✅ **CLT-38 Record of who holds a device** · `v0.5.x` — Before claiming a USB interface or RTT probe, the client
  takes an OS lock on a lock file per device and records who holds it, so a busy error names the holder ("held by
  pw, pid 4711, direct, since 14:02:03 UTC"), and on Linux also a non-ww process. A crash releases the lock at once,
  and the file takes new fields such as CLT-41's metadata without a format change. See
  `wire_weaver_client::holders`, `docs/advanced/hub_claims.md`; tested with a real second holder, killed to
  simulate a crash.
- ✅ **CLT-96 Every reachable device in one list** · `v0.5.x` — `device_list::DeviceList::list()` gives every device a
  program reaches: the hub's registry when a hub runs, then the devices found directly (USB, debug probes, the LAN,
  devices served in the process, holders' lock files). Each entry has its key, `Reach` (hub, direct, both) and
  `DeviceState`; `watch()` follows hotplug, hub, LAN and in-process changes. `ww list` uses it. See
  `docs/advanced/hub_sharing.md#every-device-in-one-list`; tested in `tests/hub_reconnect` (`device_list`).
- 🧪 **CLT-112 One board on USB and CAN is one device** — A node tells its USB serial number in `NodeInfo::serial`;
  `device_list::boards()` joins a list's entries by it, and `ww list` shows one row with an `ALSO` column. Open: the
  first check, the hub's serial of a CAN node from `NodeInfoOwned::serial_text()`, and a bench board on both.
- ✅ **CLT-36 Immediate failure of a call on a link that went down** — After the device resets or the link goes, a
  call fails at once with `Error::Disconnected` until `Commander::reconnect` connects again. Tested in
  `tests/methods` (`call_while_disconnected_fails_at_once`).
- ✅ **CLT-80 Connect that races a device's addresses** · `v0.5` — Each connect opens all of a device's WebSocket or
  in-process addresses at once and goes on with the first to open; when its link setup fails, the rest race again
  within the same connect. `DeviceInfo::location` names the winner. See `docs/transport/keep_trying.md`; tested in
  `tests/keep_trying`.
- 🚧 **CLT-79 Timing of a connect's steps** · `v0.5` — A connect opens a debug `tracing` span per step
  (`wire_weaver_client::connect_spans`). `just connect-bench` (`wire_weaver_client_benchmarks`) times the steps for
  in-process devices or a blinky board on USB: async, blocking or dynamic, one client or many, with an empty or a
  warm cache. A dropped `Commander` no longer blocks its tokio worker for 50 ms
  (`commander_drop_on_a_worker_lets_the_loop_answer`). See
  [Transport protocols](docs/transport/overview.md#where-a-connects-time-goes). Missing: the full-speed USB run
  (Nucleo G0B1RE).
- 🚧 **CLT-82 Discovery of servers on the LAN** · `v0.5` — `ww_dns_sd::Discovery` (feature `mdns`; `dns_sd` in
  `wire_weaver_client`) keeps the `_wireweaver._tcp` servers on the LAN (`FoundServer`, at most `SERVERS_MAX`) as
  they come, move and go, and `on_change()` tells the app. `ClientConfig::websocket_urls_from(UrlSource)` asks for
  the URLs at every connect attempt, and `discovery::urls(&Discovery, Select, fallback)` is such a source, so a
  keep-trying client follows a server to its new address. It needs no `usb`, so it builds for Android. See
  `docs/transport/websocket.md#finding-servers-on-the-lan`; tested in `tests/dns_sd` and `tests/keep_trying`
  (`discovery`). Missing: `ww discover`, and a discovered name where `ww` commands take a URL.
- ✅ **CLT-81 Reconnect onto another API revision** · `v0.5` — A reconnect to a device with another API hash on the
  same wire line learns the device again as a first connect does, and every clone of the `Commander` sees the new
  device; `const` values and keyed-array keys are forgotten. Until then no request goes out: it
  waits, is checked against the new API and fails where its resource doesn't hold; so does one built before the
  reconnect. Kept streams, sinks and observers resume only where their resource is still compatible; another wire line is CLT-63's, and the clock steering (CLT-46) keeps what
  the first connect decided. See `docs/transport/keep_trying.md`; tested in `tests/reconnect_revision`.
- ✅ **CLT-104 Connect reads snapshots off the runtime's threads** · `v0.5.x` — `connect()`, a reconnect and a mount
  view check the config, load the client's API, the device's cached introspection data and learned records, and put
  back what a device left out on tokio's blocking pool. Other tasks of the runtime, a current-thread one included, go
  on while snapshots load. Pointers: `wire_weaver_client` (`blocking::off_runtime`), `tests/hub`
  (`stall::connect_of_*`). `connect_keep_trying()` still waits on its caller's thread (CLT-105).
- ✅ **CLT-115 A drop never blocks a current-thread runtime** · `v0.5.x` — a client dropped on the current-thread
  runtime of its connect hands its disconnect over; since CLT-104 it waited 50 ms for the event loop its own thread
  runs. Pointers: `wire_weaver_client` (`Commander::set_loop_thread`), `tests/hub` (`stall::a_drop_on_the_runtime_*`).
- ✅ **CLT-116 Newer device without its snapshots** · `v0.5.x` — a client calls a device whose definitions its host has no
  snapshot of; before, everything under them was refused as not implemented. Such a definition is unknown, not missing:
  one warning per connection names all of them with crate and version, and only what a known definition lacks is refused
  as missing. What guards a call is what the device says of a definition it left out, so the wire has nothing new:
    - equal signatures: the same definition of the same crate version;
    - both crates on one wire line from `w1` on: the call is sent, `#[since]` is still checked against the device's
      wire version of that crate, and what the device lacks it answers with an error;
    - another wire line, another revision of the design line (EVO-41), or one crate version with two signatures:
      refused, the reason names the definition and both versions;
    - no wire version on a side: protocol compatible crate versions decide.
  A type the device left out is compared through the client's own definition, so changed type arguments are still seen.
  Pointers: `wire_weaver_client` (`compat::unknown`), docs/evolution/versions.md.
- ✅ **CLT-117 One description of a client's requests** · `v0.5.x` — every generated client takes the path, the types and
  the longest request and answer of each request from one generated description
  (`ww_client_server::request::RequestInfo`), which needs neither `std` nor an allocator. `client = "requests"`
  generates it alone, for firmware. `MAX_LEN` is the longest message of an API, `SLOT_LEN` (`slot_len = "auto"` or a
  number) leaves out the text of a common error. Pointers: `wire_weaver_core` (`codegen/client/request.rs`),
  `tests/bounded`, `tests/common_error`, `tests/dispatch_golden` (`client_*`), `examples_mcu/mcu_qemu`
  `qemu-requests`. [Docs](docs/advanced/bounded_values.md#requests-without-a-client).
- ✅ **CLT-118 One host core for PC and firmware** · `v0.5.x` — `ww_client_core` has what a client does on a link without
  IO, a clock or an allocator: link setup, pings, the accumulation window, the peer timeout and the generation and
  wire checks, as a sending and a receiving half. `Requests` matches answers to who waits: over maps on a PC, over
  fixed arrays in firmware. The std client's event loop runs on both. On a Cortex-M0+ at `opt-level = "z"` the table
  costs 194 B more than one of plain arrays (`just request-table-budget`).
- ✅ **CLT-121 In-process device behind any transport** · `v0.5.x` — `in_process::RawHost` is the host's end of an
  in-process device, message by message. A test serves a device of its own process to a client elsewhere with it, such
  as a mock behind a WebSocket for a browser. Tested in `in_process::tests::a_raw_host_moves_messages_as_they_are`.
- ✅ **CLT-122 Version refusals stay typed** · `v0.5.x` — a device refused for what it speaks fails connect with the
  refusal itself: `IncompatibleGeneration`, `IncompatibleLinkVersion`, `IncompatibleDeviceProtocol` or
  `UnknownPeerFormat`, not a `ConnectFailed` with its text. `Error::is_incompatible` tells them from failures worth
  another try. Tested in `tests/cross_version` (`generations`), `tests/wire_line` and `tests/thermo`.
- ✅ **CLT-123 Peer timeout as a setting** · `v0.5.x` — `ClientConfig::peer_timeout` says how long a device may be silent
  before its link counts as lost: 10 s by default, longer than the 3 s between its pings, or no limit. Without one, a
  program on its own pipes computes on its only thread for minutes and keeps its link; its end closes the pipes, and
  each request has its own timeout. A device sets its side by `LinkConfig::peer_timeout`. Pointers: `ww_client_core`
  (`LinkRx::set_peer_timeout`), `event_loop::core::tests::silence_never_ends_a_link_without_a_peer_timeout`.
- ✅ **CLT-124 One deadline for all of link setup** · `v0.5.x` — the link setup timeout runs from the first hello until the
  device says it is ready. A device that answers the hello and then sends nothing fails the connect at that deadline,
  also without a peer timeout (CLT-123). An older hello that arrives late restarts the device's session: the client,
  on a PC or in firmware, sees it at the `DeviceInfo` with another token and greets again, five times at most, before
  the same deadline. Pointers: `ww_client_core` (`LinkTx::device_info`, `LinkTx::greet_again`),
  `event_loop::core::tests::a_device_that_never_gets_ready_fails_link_setup`, `event_loop::core::tests::greet_again`.
- ✅ **CLT-126 A device can't grow the client's memory** · `v0.5.x` — every queue a device's messages fill is bounded.
  A plain stream's or sink's queue holds as many events as its byte limit (4 MiB at least) has room for at their fixed
  size. Data takes half of the places at most and is dropped and counted; sideband alone filling all ends the link with
  `Error::DeviceOverrun`, which names what the device did. So do introspection data past the largest bundle, a reliable
  stream past its window, and loopback answers past a running test's window. Repeated `Queued`, `Query` and `Close`
  cost one entry each, observers and counted streams drop past the same event bound. A slow reader keeps its link.
  The hub's queues: SRV-113. Tested in `event_loop::core::tests::device_overrun`.
- ✅ **CLT-133 Tiny events of a reliable stream take little memory** — the window counts bytes of data, so an unread
  stream could hold four million events of one byte, some 600 MiB. Events of up to 255 bytes are packed into chunks, two
  bytes each besides the data when they follow one another. An honest device keeps its whole window. The memory of
  the queue is limited too, to 16 times the window. Pointers: `client/run_queue.rs`, `MEMORY_PER_BYTE_MAX`.
- ✅ **CLT-106 Link setup logs a slow device once** · `v0.5.x` — the hellos resent while a device is slow, and its
  answers to them, are logged at debug level. One warning names the device once it is a second late; a failed link
  setup is an error naming it. A hello of another session, as from a device that restarted, is still a warning.
  Pointers: `wire_weaver_client` (`Command::Device`, `event_loop::core::tests::a_slow_device_*`).
- ✅ **CLT-84 Mount views** · `v0.5` — A client reaches an API mounted at a slot (SRV-76) through a `MountView`,
  which learns the mounted API through the slot, follows its backends as they come and go (CLT-81 per mount) and
  resumes its streams after a gap. Generated clients, the dynamic client, `ww observe`, `ww stream` and Python
  (TOOL-49) reach into mounts. See [Clients of a slot](docs/advanced/mount_clients.md); tested in `tests/mounts`. Not covered: a facade
  of several wire lines on a view, `ww call` (vhrdtech/ww_tools).
- ✅ **CLT-85 `ww` and Python over WebSocket** · `v0.5` — `ww --websocket ws://HOST:PORT/PATH` and Python's
  `connect(websocket_url=..)` reach a device at one WebSocket address, such as a device simulated on the PC
  (`examples/thermometer`). See `docs/advanced/choosing_a_device.md`, `docs/python.md#connecting`.
- 🚧 **CLT-75 Keep-trying connections** · `v0.5` — `PreparedConnection::connect_keep_trying()` returns the client at
  once and connects in the background, again whenever the link goes, racing the config's addresses (CLT-80) with
  backoff and a give-up time (`ClientConfig::keep_trying`). Calls fail with `Disconnected` while there is no link;
  streams, observed levels and sinks resume after each reconnect, and wait for the next one when the link goes
  before that is done. `ConnectionEvent` and
  `Commander::connection_state()` tell the app, and `retry_now()` hurries, restarts (cancel-safe) or pings an
  attempt. A WebSocket address that doesn't answer within the link setup timeout fails instead of holding the
  attempt for the OS's TCP connect timeout. See `docs/transport/keep_trying.md`; tested in `tests/keep_trying` on the
  simulated WebSocket (TR-22) on tokio's paused clock. Missing: tests over simulated UDP (TR-21) and USB; a check
  with a real WebSocket over a LAN (a phone that loses Wi-Fi); observers opened before the first connect, which fail
  with `Disconnected` until then.
- 🚧 **CLT-39 Hub routing in `connect`** · `v0.5.x` — Direct by default, the hub when it pays off. A device the hub
  holds is reached through it, and repeated short connections (N opens within T seconds, shell-launched calls
  weighted) move a device into the hub, so a loop of `ww` calls doesn't reopen it every time. User code doesn't
  change. Built in feature `hub` of `wire_weaver_client` (on by default, so a program built with default features
  reaches a held device: `tests/default_client`): the modes `Auto`, `Prefer`, `Required` and
  `Direct` (`ClientConfig::hub`, `WW_HUB`); the open counter (3 in 60 s, `WW_HUB_OPENS`; kind `Cli` counts 1,
  others 1/4); a fallback to direct in `Auto` and `Prefer` when the hub refuses; `hub::ensure_running`, which starts
  the newest hub executable (`WW_HUB_EXE`, the app itself via `ww_hub::main_if_hub()`, `ww`) detached under a start
  lock and waits up to 2 s for it; busy errors that say how to get a hub, and `ww hub take`. See
  `docs/advanced/hub_reaching.md`; tested on Linux (`tests/hub_routing`: two
  programs starting a hub at once get one, stale socket, no executable). Missing: the open counter counts USB only;
  RTT and `ipc_exclusive` local sockets go through the hub only when it holds them, when their holder hands them
  over (CLT-43), or in `Prefer` / `Required`. A routed USB connection through the SRV-29 tunnels is tested only on
  hardware, because tests can't fake the USB devices the routing picks. A check on macOS and Windows is open (it
  compiles for both).
- 🧪 **CLT-40 Reconnect after a hub restart** · `v0.5.x` — A connection through the hub that loses its link (hub
  exited, crashed, killed, handed over, device lent) reconnects by itself through a hub again, starting one if none
  runs, and tells the app (`Reconnected`, `GapReason`). It resumes counted and reliable streams, observed levels and
  sinks; requests in flight fail and are never replayed, and plain streams end with the link, as on an unplug.
  `ClientConfig::hub_reconnect(give_up)` sets the give-up time: 60 s, lent time not counted, no hub started while
  lent. See `docs/advanced/hub_handover.md#reconnect-after-a-hub-restart`. Tested on Linux in `tests/hub_reconnect`
  (`kill.rs`: `SIGKILL` twice under load, back in about 90 ms, nothing sent twice). Open: a check on macOS and
  Windows.
- 🧪 **CLT-46 Clock steering in every direct connection** · `v0.5.x` — A program that holds a device directly steers
  its clock onto the PC's UTC without code of its own, as the hub does for the devices it holds (SRV-31). It is on by
  default (`ClientConfig::clock_sync(false)` or `WW_CLOCK_SYNC=off` turns it off) and pauses as
  `Phase::ThroughHub` while the connection goes through a hub. The code is `wire_weaver_client::clock_sync`
  (feature `clock_sync`, default; `ww_clock_sync` re-exports it). It holds only a weak `Commander`, so the
  connection closes with the program's last one. `Commander::clock_sync()` controls it; `ww dfu` pauses it, and
  `ww sync` and the hub turn it off, because they steer with their own sync. See
  `docs/std_library/ww_timebase.md#steering-in-every-direct-connection`; tests `tests/io_timebase`, `tests/hub`
  (`ThroughHub`). Open on hardware: a board (rePort, Portwright) steered by a direct `ww` command or app, `ww sync`
  with a hub showing it followed, and no second steerer with the hub.
- 🧪 **CLT-43 Polite handover to the hub** · `v0.5.x` — A direct holder that allows it hands its device to the hub
  when another program wants it, and goes on through the hub after a short gap; one that doesn't is named in the
  other's error. `ClientConfig::allow_handover` defaults by client kind: command-line tools, notebooks and tests
  allow it, GUIs and services don't. The holder listens on a user-only socket named in its lock file for the
  frozen `WWHO` request (`ww_local_socket::HandoverRequest`), lets go of the device keeping its streams, and
  reconnects through the hub on CLT-40's path (`GapReason::HandedToHub`). `connect()` and `ww hub take` ask a direct
  holder before opening when a hub runs or can start. Release and reopen work on every OS. See
  `docs/advanced/hub_handover.md#polite-handover`. Tested on Linux between two processes on a
  simulated device (`tests/hub_reconnect` `polite_handover.rs`): gap 4.6 ms median with a counted stream resumed;
  a `Gui` holder refuses and is named. On real USB (rePort, `WW_LIVE_HANDOVER=off`) the link gap is 9.7 ms median,
  and 104-2068 calls fail per run of 20 calls in flight. Open: an RTT probe's gap; a check on macOS and Windows (it
  compiles by inspection only).
- 🧪 **CLT-44 Live link handover on Linux** · `v0.5.x` — The hub adopts a direct holder's live link (link, requests
  in flight, streams and subscriptions), so the device never sees a reconnect and the holder goes on through the hub
  without a gap; elsewhere CLT-43's release and reopen applies. The holder pauses, sends its link and medium
  residual (`wire_weaver_client::adopt::HandoverOwned`) to `ww_hub_api::Adopt::prepare` and releases the interface
  while keeping the device open, with no bus traffic. On `commit` the hub opens the device and goes on with the link
  (`PreparedConnection::adopt`), and the holder's event loop relinks onto its tunnel, keeping seqs and waiters.
  There is no fd passing: nusb 0.2 can't give one out. The hub needs the same `wire_weaver_client` minor; a rollback
  or cleanup runs when either side dies midway, and `WW_LIVE_HANDOVER=off` falls back to CLT-43. See
  `docs/advanced/hub_handover.md#live-handover`. Tested between processes on `usb_sim` (`tests/hub_reconnect`
  `live_handover.rs`): 8.5 ms median with 21 requests in flight, nothing lost or doubled, the device's link up once,
  plus kills and grabs at each step. On a real board (rePort, `live_bench`): 20/20 handovers in 16.7 ms median with
  20-21 requests in flight, no failed call and no link setup or control transfer from the hub; CLT-43 on the same
  board fails 104-2068 calls per run. Open: a usbmon trace of one handover showing no `Ci`/`Co` control transfers in
  the window. It needs root: `sudo modprobe usbmon`, then
  `sudo cat /sys/kernel/debug/usb/usbmon/1u > /tmp/usbmon-1u.txt` while `live_bench` hands over the rePort on bus 1.
- ✅ **CLT-97 Moving a device to the hub and back** · `v0.5.x` — An app moves the device it holds directly to the hub,
  and one it reaches through the hub back into its own process, keeping its client and streams.
  `ConnectionState::Connected` names the route (`Route::Direct`, `Route::Hub`) and `ConnectionEvent::RouteChanged`
  tells a change, live (CLT-44) or by a reconnect (tested in `tests/hub_reconnect` `live_handover.rs`,
  `polite_handover.rs`). `Commander::move_to_hub()` hands the device over without `allow_handover`, live on Linux,
  by release and reopen elsewhere. `Commander::move_to_direct()` takes the device back by release and reopen through
  the hub's `Claims::give`, refused with `MoveError::InUse` naming the other programs. See
  `docs/advanced/hub_handover.md#moving-a-device-back-into-the-program`, `tests/hub_reconnect` `device_move.rs`.
- ✅ **CLT-98 Live move of a device back from the hub** · `v0.5.x` — On Linux, `Commander::move_to_direct()` takes
  a USB device's live link back from the hub: the device sees no reconnect, calls in flight are answered once, and
  streams and observed levels go on, with one `RouteChanged` event. The hub's `Claims::give_live` drains the
  program's tunnel, pauses its link and answers with the residual and the seqs of the program's requests in flight.
  A refused live move falls back to CLT-97's release and reopen; a device lost after the hub let go is reconnected
  directly. See `docs/advanced/hub_handover.md#live-move-back`, `tests/hub_reconnect` `device_move.rs`.
- ✅ **CLT-99 Learned APIs kept by API hash** — A client keeps the checked result of learning an API (definitions
  put back, the device's API compared with its own) in `~/.wire_weaver/learned/`, keyed by the client's and the
  device's API hashes, and a repeat connect loads it: 1.1-1.3 ms instead of 16 ms for a keyboard's API on an M1. A
  file with a wrong checksum, length or format, over its size limit or of another pair is learned again and
  rewritten. See `docs/api/introspection.md#learned-apis`, `wire_weaver_client::learned`.
- 🚧 **CLT-100 Connect and a call through the hub in a few ms** — A one-shot CLI (connect, two reads, disconnect)
  took 27-35 ms against a keyboard the hub holds. `connect()` in `HubMode::Auto` reads the hub's lock file instead of
  connecting to the hub to ask its registry (11 ms to 0.4 ms), and disconnecting no longer sleeps 3 ms after the last
  frame: closing the medium waits for it. A Commander dropped after its own `disconnect()` sends nothing more (it
  waited 1 ms for the stopped loop), and a generated client's own API loads on a thread while the connect scans, asks
  the hub and links (1.4 ms). Connect 14 ms to 3 ms; `truekeys firmware` 6-7 ms wall. Tests
  `hub::route::route_tests::auto_goes_through_the_hub_its_lock_file_names`,
  `usb::event_loop::tests::disconnect_waits_on_no_timer`,
  `client::prepared_disconnect::tests::commander_dropped_after_disconnect_sends_nothing`,
  `learned::tests::the_client_api_loads_while_the_connect_goes_on`. Open: the device's learned record (1.4 ms, a third
  of it shrink_wrap decoding a `Vec<u8>` byte by byte), the round trip of a call through the hub (1.3 ms).
- ✅ **CLT-45 One lock file per device key** — Every device key maps to a lock file name of its own, also on a
  case-insensitive filesystem, so a USB device with a crafted serial can't make another one look held. See
  `wire_weaver_client::holders`.
- ✅ **CLT-48 Fallible methods in multi calls** · `v0.5.x` — A method returning `Result<T, E>` (such as
  `ww_i2c::I2c::i2c_read`) fits into a multi call (CLT-15) mixed with infallible ones, and each position answers
  what its single `call()` would. A write and read burst to a USB-C PD controller then takes one USB round trip,
  with no server change. See `docs/api/multi_requests.md#methods-returning-result`, `tests/methods`.
- ✅ **CLT-49 Same method twice in a multi call** · `v0.5.x` — A multi call may name the same resource more than
  once, such as two `ww_i2c::I2c::i2c_write` in one burst; answers come back in tuple order. See
  `docs/api/multi_requests.md#several-resources-at-the-same-level`, `tests/methods`
  `multi_call_same_method_twice`.
- ✅ **CLT-54 `exact_units::Fixed` in dynamic clients, `ww` and Python** · `v0.5` — A `Fixed<U, P, T, B>` (STD-55)
  and `Index` / `IndexFrom1` / `Seq` (STD-58) are read from introspection data alone, shown as the typed values show
  themselves (`4 KiB`, `#3 (Sample)`) and written exactly into the stored scale, refusing what doesn't fit. `ww`,
  the dynamic client, Python and C agree with `exact_units` bit for bit (conformance `stdlib.si.*`; C's model-built
  cases wait on API-26), and a GUI's slider limits come from `Storage::bounds` (the widget is TOOL-6's). See
  [In clients](docs/std_library/units_in_tools.md#a-fixed-in-ww), `tests/quantities`, `tests/customary`,
  `wire_weaver_py/tests/test_offline.py`.
- ✅ **CLT-65 Points and counts in the dynamic client** · `v0.5` — The dynamic client and Python show and convert a
  `Point<O, Fixed<..>>` from its origin (INT-13), exactly: a register that reads 0 at 25 °C shows as `25.5 °C`, not
  `2500 cK`. Writes go back into the same origin (another origin is CLT-69), and counts (`DynCount`) write back into
  the target's own storage. See `docs/std_library/points_and_origins.md`, `tests/quantities`,
  `crates/model/ww_quantity/src/lib.rs`, `wire_weaver_py/tests/test_offline.py`, conformance `stdlib.si.point.*`.
- ✅ **CLT-70 Typed times of batched items** · `v0.5` — Batched stream items carry their time's type, so a timed
  item's `t` is a `DeviceMicros<u64>` unwrapped per handle; untimed and observe streams and the dynamic client keep
  `Second`. See [Docs](docs/advanced/batched_streams.md), `docs/std_library/time_unwrapping.md`,
  `tests/streams_batched`, `tests/generics`, `tests/quantities`, `tests/series`.
- 🧪 **CLT-52 Host send queue ordered by priority** — Requests that wait for a free seq, for room at the device
  (TR-37) or for the transport go out by priority, one priority in the order they were made, so an urgent request
  overtakes a long queue of default ones. The messages of a `CanBus` do too. Open: the first check. See
  [framer](docs/advanced/framer.md), `wire_weaver_client` `can::tx_queue`.
- 💡 **CLT-67 Wire form of an `AnyQuantity`'s unit in Python** — `ww.Quantity` keeps the resolved unit (symbol,
  `dim`, `to_si()`), not the `SIExpr` it came in (a `Def` or a `Ref`, STD-107), and writes the API's units by
  reference (CLT-66). A `unit_expr` view and a way to write a unit in full would let the conformance corpus check
  Python's `AnyQuantity` bytes; `stdlib.si.any_quantity.*` carries a gap mark until then.
- ✅ **CLT-61 Hello wire checked against the bundle's** · `v0.5` — A device whose hello wire differs from its own
  introspection bundle's is refused with `Error::HelloWireMismatch`, naming both wires, also when the API hash
  matches the host's. A revision-only wire bump changes the API hash, so it gets its own cache entry. Test
  `wire_weaver_client`
  `compat::tests::resolve_api_match_refuses_a_hello_wire_that_differs_from_the_bundles`.
- ✅ **CLT-62 Fallible `WwClient::try_from_cmd`** · `v0.5` — `WwClient::try_from_cmd` is fallible, so a facade of
  several wire lines (EVO-28) that lacks a line's client gives a connect error (`Error::NoClientForLine`), not a
  panic. See `docs/evolution/multi_line_host.md`; tests `wire_weaver_client` `ww_client_tests::*`.
- ✅ **CLT-64 Facade for several wire lines without boilerplate** · `v0.5` — `wire_weaver_client::facade!` builds a
  driver over several wire lines from its operations, written once, and its lines as enum variants. Dispatch is by
  enum, nothing is boxed, and a line that misses an operation it doesn't mark `#[unsupported]` is a compile error;
  it is async only. See `docs/evolution/multi_line_host.md#the-facade`, `tests/thermo`, trybuild tests
  `wire_weaver_client` `tests/facade_ui.rs` (`just test-facade-ui`).
- ✅ **CLT-63 Reconnect into another wire line** · `v0.5` — When a DFU brings a device back on another wire line,
  `Commander::reconnect` refuses with `Error::ReconnectedOnAnotherLine`, and `reconnect_as` or a facade's
  `reconnect()` picks the new line's client; kept streams end, because their paths assumed the old line. The
  hub-supervised reconnect (CLT-40) gives up with the same message. See `docs/evolution/multi_line_host.md`; test
  `tests/thermo` `lines::reconnect_after_a_dfu_to_another_line`.
- ✅ **CLT-134 Points written as they are read** — `ww` and `wire_weaver_client::expr` take a `Point` as `"25 °C"`,
  `q!("25 °C")` or `q!(298.15 K)`, and print it as `q!("25 °C")`. A plain number is refused, as it could be either; a
  string alone works for every quantity. Pointers: [Docs](docs/reference/cli/explain.md#writing-values), `ww_quantity`
  `expr.rs`, `tests/quantities` `points_written_as_they_are_read`.
- 💡 **CLT-69 Write of a `Point` into a different origin through `DynQuantity::to_value`** — CLT-65's `to_value`
  writes a `Point<O, Fixed<U, P, T, B>>` back only when the `DynQuantity`'s own origin is the same `O`, so the offset
  cancels. A point of a different origin (°F into a °C field) needs the full affine between them (both origins'
  offset and step, a reference check, point.rs's `Affine`) and is refused. A `DynQuantity` without an origin,
  written into a `Point`, would mean the physical value from the reference's zero (`to_si_f64`'s inverse). Not
  needed yet: the EVO-28 bench only reads points and writes back what it read.

## Transports and protocols (`TR`)

- ✅ **CLT-68 One sub-level client for a stdlib trait shared by lines** · `v0.5` — The lines of one crate that reach
  the same sub-trait (a `ww_stdlib` one or the crate's own) share one generated client type for it, checked at
  compile time against the trait's signature. The device is unchanged, and each line's `#[since]` is still checked
  per call. See `docs/evolution/multi_line_host.md#shared-sub-traits`, `tests/shared_sub_level`.
- ✅ **TR-1 `ww_framer`** — It packs many small messages into one packet or splits a big one across packets, with a
  1-byte U2Head, a CRC and recovery from missed frames; fuzzed.
- ✅ **TR-2 `ww_link`** — Link setup, device info and the API version exchange.
- ✅ **TR-3 USB**, **RTT**, **WebSocket**, **UDP** and **in-process** — In-process carries messages, or simulated USB
  with real USB framing and packet sizes (`in_process::usb_device`), simulated UDP (TR-21) and simulated WebSocket
  (TR-22).
- ✅ **TR-4 USB CDC-NCM** — WebSocket over a USB network adapter, with a DHCP server so the host gets an address by
  itself, ping and a hello page over HTTP (`examples_mcu/rp2`, `ww_ws_ncm`); UDP the same way (`ww_udp_ncm`).
- ✅ **TR-14 Link tap** · `v0.5` — Every client transport and `ww_device`'s framers take a `Tap` that records what
  crosses the link (sessions, link events, frames and messages each way); with `NoTap` a G0 firmware is the same
  size. The decoder, `ww_tap_decoder` in ww_tools, pairs requests with replies (TOOL-9) and gives framer and link
  statistics; this repository has no `ww_tape` dependency, and a capture tool implements `Tap` itself (P2555
  eventfull tap; the `Recorder` is gone with TOOL-14). See `docs/advanced/tap.md`. Open: the tap of a ww server's
  clients (`ClientMap` records are defined, nothing writes them yet).
- ✅ **TR-15 Frame prefix and link setup token** · `v0.5` — A random link setup token starts a fresh framer session,
  so stale frames after a reconnect are dropped. Each medium gets the checks it needs: USB none (`SeqPrefix` as a
  diagnostic), UDP a frame counter and a CRC-32 on every message. It is a wire change of the link
  (`docs/evolution/crate_layers.md`). See `docs/advanced/link_sessions.md#setup-token`,
  `docs/advanced/framer.md#frame-prefix`, fuzz target `framer-lossy`.
- ✅ **TR-19 Byte-stream transport** · `v0.5` — Client and server run over any futures-io byte stream (crate
  `ww_byte_stream`): TCP, a command's stdin and stdout (`ssh host svc --stdio`) or a stream the program opens, such
  as an iroh bi-stream, and one listener can serve several APIs by name. Resync and a checksum for lossy streams are
  not built (P2401#3nov-0645d). See `docs/transport/byte_streams.md`,
  `docs/advanced/service_listeners.md#byte-streams`, `tests/host_server`, `wire_weaver_client` `byte_stream::tests`.
- ✅ **TR-21 Simulated UDP** · `v0.5` — `in_process::udp_device` carries UDP datagrams without the kernel, so tests on
  tokio's paused clock drive the accumulation windows and link setup retries exactly and don't depend on the
  machine's load. See `docs/transport/udp.md#simulated-udp-in-tests`, `tests/dfu_scenarios`.
- ✅ **TR-22 Simulated WebSocket** · `v0.5` — `in_process::ws_device` runs the `ws` transport and `ww_device::ws`
  over an in-memory pipe, so tests on tokio's paused clock decide the order of both ends' frames and don't depend on
  the machine's load. See `docs/transport/websocket.md#simulated-websocket-in-tests`, `tests/dfu_scenarios`.
- ✅ **TR-23 USB vendor descriptor constants without embassy** · `v0.5` — The USB vendor descriptor constants and
  their encoders live in `ww_link`, so a USB stack without embassy (`bedrock_usb`, embedded_bedrock P2401) writes the
  same bytes as `wire_weaver_usb_embassy`. See `ww_link` (`USB_DEVICE_CLASS_GUID`, `usb_version_descriptor`).
- ✅ **TR-32 DNS-SD announcement of WebSocket servers** · `v0.5` — Crate `ww_dns_sd` announces a WebSocket server on
  the LAN as `_wireweaver._tcp`, with its path, API, wire and id, through an in-process mDNS responder or Avahi. It
  announces to the whole LAN with no peer authentication until TR-24 (planned); client-side discovery is CLT-82. See
  `docs/transport/websocket.md#announcing-on-the-lan`, `tests/dns_sd`, example `blinky_ws_device`.
- ✅ **TR-26 Reassembly per sender in `ww_framer`** — On a medium several senders share, `FramedRx` and
  `FramedRxOwned` reassemble each sender's split messages in a slot of their own, with a `SeqRx` per slot. The medium
  gives each frame a key (on CAN, the source id and priority class), the firmware sizes the slots (`N`, one by
  default at no cost), and `abort(key)` drops one sender's partial message. A sender without a slot takes the least
  recently heard slot without a partial message. When there is none, its whole messages pass the slots, and its `Start`
  (with a frame prefix any frame) drops the least recently heard partial (`SlotStats`).
  `ww_device`'s `PacketSource` hands its key to the framer. See
  [several senders](docs/advanced/framer.md#several-senders), fuzz target `framer-keyed`.
- ✅ **TR-28 Bus link: one ww_link session per peer** — A `ww_device::Server` serves up to `N` hosts on one medium
  (`with_sessions`, or `init` in place in a `static`): its `LinkTable` keeps a link session per sender key, each with
  its own hello, pings, peer timeout and `ConnectionId`. The sender's address reaches the request's `CallContext` as
  its peer, a reply goes only to the session that asked, and other events go to every session that is up (SRV-104).
  The hello goes split through the framer where a medium has no frozen hello frame. `udp_server` serves several
  hosts on one socket. On a Cortex-M0+ at `fw-z`, one host costs 1.1 KB of flash and 112 B of stack (`main` and
  `serve` frames) over the one-session link, and each further session about 310 B of RAM. Pointers:
  `docs/transport/udp.md#several-hosts-on-one-port`, `ww_device` `tests::sessions` and `tests::udp_server`,
  `examples_mcu/rp2` `ww_udp_ncm`.
- ✅ **TR-27 Head out of band, priority on the message** — A `Head` can keep its kind bits beside the frame
  (`Head::OutOfBand`): `Tx::flush_frame` hands them to the medium with the frame and `FramedRx::stage_with` takes
  them back, one message per frame. `ww_link::CanFraming` puts them in the 29-bit CAN ID (`CanId`) and takes the
  length from the DLC, so a classic frame carries 8 bytes of a message. The priority travels with each message from
  server and client to `MessageTx::write_message`, `PacketSink::write_frame` and the host transports; an urgent
  message flushes the staged frame, and USB and UDP keep their bytes and order. On a Cortex-M0+ at `fw-z`, the
  flash budget's floor grows by 8 B (sync and `use_async`), `qemu-media-one` by 28 B with a `serve` frame 16 B
  smaller, and the `nucleo_g0b1re` USB firmware by 212 B. Pointers:
  [the framer on CAN](docs/nomicon/framer_can.md), `ww_device` `tests::can`, `ww_framer` `can`, `ww_can_sim`
  `layout` tests.
- ✅ **TR-34 Packed CAN FD frames** — `ww_link::CanFdFraming` keeps the heads in band (`ww_framer::can::CanFdHead`)
  and sets the ID's packed bit, so a CAN FD frame holds as many messages as fit; zero bytes pad it to its DLC length
  (`Head::FRAME_LENS`). `CanSink` and `CanSource` take the bus's form, 64-byte frames on FD, and drop frames of the
  other form. Other firmware grows by 4 B on a Cortex-M0+ at `fw-z`. Pointers:
  [the framer on CAN](docs/nomicon/framer_can.md#can-fd), `ww_can_sim` `packed` tests, `ww_device` `tests::can`.
- ✅ **TR-38 CAN interfaces registered by other crates** — A crate registers a `CanOpener` with `inventory`: a
  prefix of bus names and a function that opens the interface and attaches it. A connection to a bus of such a name
  opens it, so a program gets a kind of interface by linking the crate (ww_stdlib's `ww_can_bridge`, `ww_can@500k`).
  See [CAN, host side](docs/transport/can.md#host-side), `can::tests::openers`.
- 🧪 **TR-42 CAN adapters list themselves** — `can::list_adapters` finds the CAN buses a PC can open, with name,
  state and bit rate, and opens none: each `CanOpener` brings its own `ListFn`, gs_usb adapters come from the USB
  enumeration, SocketCAN interfaces from rtnetlink. A name that opens nothing is a `can::UnknownBus` with the closest
  name and the list. Hardware check open. [Docs](docs/transport/can.md#host-side).
- ✅ **TR-40 An awaited close of a CAN bus** — `CanBus::close` closes the bus for every holder and awaits
  `CanInterface::close`, which puts the controller back as the interface found it; `can::close_all` closes every bus
  of the process. `ww` closes them after a command, the hub before it exits. A restore in `Drop` alone did not finish
  when the program ended right after. See [CAN, host side](docs/transport/can.md#host-side), `can::tests`,
  `ww_hub` `tests::shutdown_closes_the_can_buses`.
- 🧪 **TR-6 CAN** · `v0.5.x` — A client reaches the server on one node of a CAN or CAN FD bus by its node id, with
  `ww_client_server` on Data0 and Data2 over the bus link: the 29-bit ID carries priority, framer head, destination, source
  and a count, a split message ends with a CRC-16. Nodes use `ww_device::can` (`mcu/wire_weaver_can_mcan` on M_CAN,
  `can_blinky` on B129A); the host's `CanBus` runs SocketCAN or gs_usb with an event loop per node, hub key
  `can:<bus>:<node>`, and `CanStats` count repeats, gaps and RX FIFO losses. Hardware check open: CBUS-6. See
  [CAN](docs/transport/can.md), `wire_weaver_client` `can::tests`, `ww_device` `tests::can`.
- 💡 **TR-5 USB CDC-NCM extras** — Tests on Windows, macOS, iOS and Android; files from an SD card served over HTTP;
  mass storage with a README.
- 🧪 **TR-39 Bit-rate switch on SocketCAN** — `SocketCan` switches a CAN controller's bit rates over rtnetlink (link
  down, new timing, link up), so a bus on SocketCAN follows a switch of the whole bus (CBUS-15). It needs
  `CAP_NET_ADMIN`: `CanBus::check_bit_rates` asks the kernel before any node hears of the switch. Refused bit rates
  bring the old ones back, and the bit rates found return with their sample points. Open: the first check and
  `just hw-socketcan` on a real controller. See
  [the bit rate of a whole bus](docs/transport/can.md#the-bit-rate-of-a-whole-bus).
- 🧪 **TR-35 Urgent bypass on CAN** — A one-frame urgent message is sent past a split message in progress, instead
  of waiting for its End: on the host always, on a device for the events of a `can::UrgentQueue` (feature `urgent`,
  `CanSink::with_urgent`). A receiver with one slot loses neither message. Open: the first check, and a run on a
  board. A device's urgent replies wait for the message being sent. See [What goes first](docs/transport/can.md#what-goes-first), `wire_weaver_client`
  `can::tests::priority` and `can::tests::device_order`.
- 🧪 **TR-36 CAN on the link tap** — A CAN connection records its frames as `Medium::Can` with `Framer::Can`: the
  identifier, then the data field. Open: the first check, and `ww_tap_decoder` (vhrdtech/ww_tools), which doesn't
  know `Framer::Can` yet and has to pair the host's messages with frames that priorities reorder (TR-35). See
  [capturing traffic](docs/advanced/tap.md#frames-on-can).
- 🧪 **TR-37 Requests in flight per CAN node** — A node names the request frames its RX FIFO has room for
  (`LinkConfig::rx_frames`, `DeviceInfo::rx_frames`, EVO-110), and a host holds back requests beyond that. Requests
  without a reply are not counted. Open: the first check, and `can_blinky` on the board. See
  [Requests in flight per node](docs/transport/can.md#requests-in-flight-per-node), `wire_weaver_client`
  `can::tests::request_window`.
- ✅ **TR-45 Receive queue of the FDCAN driver** — The interrupt of `wire_weaver_can_mcan` moves received frames from the
  controller into an `RxQueue`, a `static` whose size the firmware chooses, so a server that sends or runs a handler
  loses none. Slots and the time sync have 8 places of their own there, which ordinary frames never take, and the server
  gets stops and slots first. When the 8 places are full, a new slot replaces the oldest one. Ordinary frames that find
  the queue full are dropped and counted apart. Checked on an STM32G0B1 for an hour, before slots had places of their own
  ([two boards on a real bus](docs/advanced/board_calls_board.md#two-boards-on-a-real-bus)).
  See [Requests in flight per node](docs/transport/can.md#requests-in-flight-per-node).
- ✅ **TR-46 Bus-off wait of the FDCAN driver** — After bus-off `wire_weaver_can_mcan` waits 10 ms, then twice as
  long each time up to 200 ms, before it returns to the bus, and starts at 10 ms again after a second without a fault.
  A firmware can set other waits. Checked with a shorted bus between two boards. See
  [Bus-off](docs/transport/can.md#bus-off).
- 🧪 **TR-49 Redundant CAN** — A node sends every frame on two or more CAN buses and a receiver takes the first copy,
  so a bus that breaks fails no call and nothing runs twice; no byte is added.
  `ww_device::can::redundant::RedundantCan` (feature `redundant`) makes one driver of several, for sessions and
  Chorus. Simulated with two and three buses. Two cost 8.6 KB of flash and 0.9 KB of RAM on a Cortex-M0+ at `fw-z`,
  one bus nothing. A bus that lags keeps the frames that no other bus sent (`CanQueue::cancel_all_but`).
  Limit: when others keep a bus busy for several milliseconds and the last other bus breaks before it sent all, the
  rest is lost. A bus that is back waits up to 32 windows for one that others keep busy, 4 when nobody acknowledges
  there. A Chorus node on several buses follows the bus's time, leads it and passes it on to a bus without it
  (`BusSyncs`, `with_time_on`). With three buses a node can wait until two copies agree (`split_voting`); a frame is
  then lost when the deciding copy comes after a later frame. Two boards on
  real buses: a shorted bus fails no call (`docs/transport/redundant_can.md`). Limit: two boards with one id on different buses are not found. Open: a
  bridge that is on several buses for its host, blocking servers, and voting on real buses. See
  `ww_link::can::redundant`, `tests/redundant_can`.
- 🧪 **TR-50 Waits of a CAN node's frames** — A node tells how long its frames wait before they go on the bus, by
  priority: a histogram before the controller takes the frame and one in the controller, the longest wait with its
  identifier, frames never sent and lost TX events. `ww_device::can::waits` and `McanCan::with_tx_waits` (feature
  `tx-waits`, nothing in the build without it), read with `ww` through the optional trait `ww_chorus_api::TxWaits`.
  Limit: the time in the controller doesn't tell other frames from failed attempts. Run on an STM32G0B1 with
  CAN FD on two buses (28 Dec 2026). Missing: the cost in interrupt time, and a run on an STM32H7. See
  [How long frames wait](docs/transport/can.md#how-long-frames-wait), `tests/tx_waits`.
- 🚧 **TR-51 Holding frames back for a schedule** — A node takes its waiting frames back from the CAN controller before a
  block of slots and returns them after it: hold, prepare, start, close and release (`ww_device::can::hold`), one frame
  per critical section, on any number of buses. The simulated bus has it as `ww_can_sim::HoldDriver`, the STM32G0 and H7
  as `wire_weaver_can_mcan::McanHold`.
  On both chips the TX FIFO is empty after a cancellation, also in bus-off (`mcu/wire_weaver_can_mcan/hil`). `hil_slots`
  beside it ran the hold on an STM32G0B1 and an STM32H725, on one and two buses. Between its steps the interrupt reads
  received frames, since the controller of the G0 has room for 3. It gives way between the frames it takes back, and with
  the task of the values above CAN line 0 no slot stayed empty in 53 s on two full buses. A step reads the controller
  once. A slot needs only one frame taken back on each bus before it. Each bus arms
  its slot before the next one is prepared. On two full buses an STM32G0B1 has 4 % of its slots ready too late for the DMA
  on the first bus and about half on the second. An STM32H725 at 128 MHz has none and 0.3 % with a lead of 400 µs. The
  interrupt starts a late one. Missing: the flash cost.
  See [Holding frames back](docs/transport/can.md#holding-frames-back-for-a-schedule).
- 🚧 **TR-52 Stops in an interrupt** — A frame of priority 7 calls a function of the firmware in an interrupt of its own,
  without waiting for the server, and then goes on to the server as any request. Repeats and the copies of redundant
  buses don't call it again. `wire_weaver_can_mcan::StopReceiver` on the STM32G0 and H7; firmware without it keeps its
  filters and code. Limits: a critical section delays the function, and a node must run a version whose time sync is at
  priority 6. [Measured](docs/transport/time_triggered.md#measured-on-boards) on both. Missing: the flash cost. See
  [Stops](docs/transport/can_stop.md), `examples_mcu/nucleo_g0b1re/src/bin/can_blinky.rs`.
- 🚧 **TR-53 A stop before the node's own frames** — One frame of level 7 passes all that its node has waiting, with or
  without a schedule, also from an interrupt. A copy is kept until it is acknowledged, over a reset and a bus-off
  (`ww_device::can::hold::CanStop`). On several buses, `RedundantCan` gives it up a copy window after one bus delivered
  it. A receiver delivers the first one after a restart too. On the STM32G0 and H7 `wire_weaver_can_mcan::McanHeldTx`
  sends it, on the H7 also from a TX buffer of its own. Missing: a run on a board. See
  [Sending a stop](docs/transport/can.md#sending-a-stop).
- ✅ **TR-54 Maximum age of a published value** — A value that waits longer than one publish period, or a limit of the
  firmware, is cancelled in the CAN controller and counted, with or without a schedule and on any number of buses
  (`ww_device::can::age::MaxAge`), on the STM32G0 and H7 with `wire_weaver_can_mcan::McanHold`. It ran on an
  STM32G0B1 with two full buses and shorts of one. See
  [How old a published value may get](docs/transport/can.md#how-old-a-published-value-may-get).
- ✅ **TR-55 Slot start by hardware** — A timer and DMA start the frame of a slot, so an interrupt or a critical
  section of the node can't delay it. The interrupt then only counts the frame, or starts it where the hardware
  didn't. A stop still goes out at once. `ww_device::can::hold::CanHold::arm_slot`, and on the STM32G0B1 and H725 the
  feature `slot-timer` of `wire_weaver_can_mcan`; `slot-interrupt` leaves it out. Measured with both boards on two
  full buses, also with shorts of the first one. See [The start by
  hardware](docs/transport/time_triggered.md#the-start-by-hardware).
- ✅ **TR-57 A repeat is known by its content** — A CAN frame with the count last heard is dropped as a repeat only when
  its content is the same too, so a node with filters loses no new frame after 63 that it did not see. It takes 2 bytes
  per source and priority class (`ww_link::can::RxCounts`). See [Lost and repeated
  frames](docs/transport/can.md#lost-and-repeated-frames). Measured with an
  STM32G0B1 and an H725 on two buses: no value missing.
- 🚧 **TR-7 UART** · `v0.5.x` — A host reaches a device over a serial line. `ww_framer::uart` makes packets of its
  bytes, COBS with a CRC-32, `ww_device::uart` serves one host, and `wire_weaver_client`'s `uart` feature opens a
  serial port. The hello has a frozen packet (`ww_link::hello::uart`), so a host that starts again connects at once.
  Missing: a run on a board and a Windows port. See [UART in depth](docs/transport/uart.md).
- 💡 **TR-8 IP / WireGuard** · `v0.5.x`.
- 💡 **TR-9 EtherCAT**.
- 🐛 **TR-33 UDP frame counter aliasing on a datagram held back by 9 or more** — `SeqPrefix` has a 4-bit counter. A
  datagram that arrives after 9 to 15 later ones looks ahead, so it is taken as new and delivered out of order, and
  up to 8 datagrams in order after it are dropped as late. `tests/totals` `reordering_past_the_link_window_settles`
  hits it: the running totals step back, then settle. A fix is a wider counter on UDP (a second prefix byte, or the
  epoch's 2 spare bits), which is a link wire change. Real Wi-Fi rarely reorders that deep, because its block-ack
  reorder buffer hands frames up in order.
- ✅ **TR-29 Simulated CAN bus** — `ww_can_sim`, an in-process CAN and CAN FD bus like TR-21's simulated UDP, for
  tests of the bus link (TR-28), TR-6 and Chorus without hardware: arbitration by ID, frame times with stuff bits on
  tokio's paused clock, error frames, double reception (an error in the last EOF bit), RX FIFO overflow, bus-off and
  recovery, bxCAN's mailbox order, power loss, a `candump -L` log. Faults are per transmission, the ID's bits mean
  nothing to it. See `docs/transport/simulated_can.md` and `crates/host/ww_can_sim/tests/it/` (`layout.rs` runs the bus link's
  `CanId` and `CanFraming`). `Driver` (feature `ww_device`) runs a `ww_device` server on a node. Not simulated:
  remote frames, sample points, classic nodes on an FD bus.
- 📋 **TR-30 RS-485 and UDP multicast as bus media** — A bus prefix with source and destination where the medium has
  no ID field. RS-485 replies come in time slots by rank (half-duplex, no arbitration); UDP uses one multicast group
  per bus, with replies unicast to the requester.
- ✅ **TR-13 RTT server panic on the first request** — The async `Server::handle` polls for a waiting request with
  the calling task's waker, so an RTT device answers its first request instead of resetting: embassy-time panics on
  a waker from outside its executor (the check came with TR-12). Checked on Portwright over RTT through a J-Link;
  USB is not affected. See `ww_device` `server.rs` `poll_once_here`.
- 🧪 **TR-16 Local socket transport** · `v0.5.x` — Client feature `local_socket` reaches a device served by another
  process on the same PC (`ClientConfig::ipc_path`), over a Unix socket (Linux, macOS) or a named pipe (Windows)
  through `interprocess` (crate `ww_local_socket`). It is user-only: a 0700 runtime directory, a 0600 socket, an
  owner-only pipe DACL, and the peer's user checked on both ends. The frozen `WWHB` preamble picks the hub or a
  device, then `len | kind | payload` messages follow. The device side is `local_socket::device::device_medium()`
  for `ww_device::Server` (`docs/advanced/service_local_socket.md`). Tested on Linux, end to end with the device
  e2e suite. Open: a check on macOS and Windows (it compiles for both).
- ✅ **TR-17 USB VID:PID** · `v0.5.x` — `ww_usb_id::UsbId` with `usb_init_with_ids()` lets a firmware set its own VID:PID in
  `wire_weaver_usb_embassy`; plain `usb_init()` keeps the `0xc0de:0xcafe` test ID. embedded_bedrock's board presets
  use it (`[usb] vid/pid`). See `docs/transport/usb.md`.
- 💡 **TR-10 One-shot connect** — No link setup at all: the host sends the API hash and its requests in one go. When
  the hash matches, the device runs them right away; else it answers with its hash and drops them, and the normal
  setup follows. With message aggregation both arrive in one packet or frame, so a request over LoRa or LTE-M costs
  no extra round trip (introspection skipped by hash, CLT-7). Open: replayed and duplicate packets (CLT-17), which
  requests may run unannounced, how the hash is versioned. `ww_dfu` updates over slow links need it.
- 📋 **TR-20 TLS** — TR-19 over rustls: a server certificate, the client verifying by CA or pinned key, and optional
  client certificates as the peer's key (SRV-46).
- 💡 **TR-11 MQTT / store-and-forward transport** — Devices offline most of the time pick up a retained message on
  wake (an update plan, config), and replies wait on the broker. Look at MQTT-SN and LwM2M first.
- 🚧 **TR-12 USB throughput on small MCUs** — Measured with `ww usb-loopback` on Portwright (STM32G0B1, Cortex-M0+
  at 64 MHz, USB FS behind the board's HS hub). Done: U2Head encodes and decodes whole bytes in a u32 instead of bit
  by bit (`ww_framer` `framed.rs`), which took about 15% of the device's CPU per packet.
  `WireWeaverClass::with_endpoints()` lets firmware allocate the endpoints, such as double-buffered bulk ones: raw
  bulk OUT on the G0 goes from 500 to 950 kB/s (Portwright, embassy-rs/embassy#7275). `usb_init_with_endpoints()`
  offers the same choice to callers of the single-function `usb_init()`, who can't reach its private `UsbBuffers`.
  Reply flushing belongs to request priority (CLT-50, SRV-42): a reply goes out at once only when its request is
  urgent, which supersedes the lone request and reply flushes. Next: CRC through a pluggable checksum, so MCUs can
  use their CRC unit (about 13% of the CPU per packet on the M0+).

## Bus API (`ww_chorus`, `CBUS`)

Chorus is the bus counterpart of `ww_client_server`, carried on ww_link's Data1 over a shared medium (CAN, CAN FD,
RS-485, UDP multicast). It sends to all nodes or a group, a value per group member in one frame, collects one reply
from every node and acts together on a sync. Nodes run different firmware; they share traits with `ww_global` ids
(SRV-61) and a bus API crate with the groups, sync points and staged items. A Chorus request names a trait by its
id and an item in it (a group address implies the trait), and the node runs the same generated dispatch as for
Data0. Unicast Data0 to one node over the same bus is TR-6.

- ✅ **CBUS-1 Chorus wire model and the bus API crate** — `wire_weaver/ww_chorus` holds the envelope
  `ChorusMessage`: `Call`, `Read`, `Write`, `WriteEach` (one fixed-size value per rank), `Sync`, `At`, `Publish` and
  the replies `Value` and `Refused`, with seq 0 for no reply. A target names a trait by its `ww_global` id (SRV-61),
  or nothing for a group, whose address implies its trait. A `#[chorus_bus]` root lists the roles, `group!` and
  `sync!` into `ApiBundle::bus` on its own wire line, and the checker keeps them append-only (`Rule::Bus`). Docs
  `docs/api/chorus.md`, fixture `tests/chorus_bus_api`, conformance cases `chorus.*`, bytes `crates/protocol/ww_chorus/tests/it`.
- ✅ **CBUS-3 Node runtime and server codegen** — `ww_codegen!(.., chorus = bus_api::Bus)` generates a table from
  global trait id to the base path in the node's own tree. `ww_chorus::Node`, a static, runs each Data1 request
  through the existing `process_request` with the caller in the context; `ww_device`'s `Server::with_chorus` serves
  it, with link sessions or without (`with_sessions::<0>`). A sync is the commit of API-66, `At` waits in its slots.
  `ww_link`'s `CanFilter` gives the controller filters, set by `wire_weaver_can_mcan` (G0, H7). A node costs 3.6 KB
  of flash on a Cortex-M0+ at `fw-z` (`just chorus-budget`). Docs `docs/api/chorus.md`, tests `tests/chorus`.
- ✅ **CBUS-2 Discovery** — A heartbeat every node sends (uptime, health, mode, unique-id hash, API hash bits), the
  roster on the host, and node info by request-all. Plug-and-play node ids by unique id with an allocator role,
  conflict detection when two nodes take one id, setting the id and bit rate of one node by its unique id, and a
  bit-rate change of the whole bus staged with `At`. The roles `BusNode` and `Allocator` (`ww_chorus_api`),
  `ww_chorus::discovery` without I/O (`NodeDiscovery` on CBUS-3's message reader, `Roster`, `IdAllocator`,
  `BitRateSwitch`), anonymous sources and the allocator address in `ww_link`, `ww_device`'s
  `Server::with_discovery`, and `wire_weaver_client::can::discovery::BusDiscovery`. A bootloader without a role takes
  part with `with_discovery_only` and `NodeDiscovery::movable`. Tested on `ww_can_sim` with
  boards plugged in and out, two boards on one id and a bit-rate change of the whole bus. Discovery adds 6.2 KB of
  flash to a node on a Cortex-M0+ at `fw-z` (`just chorus-budget`). Docs `docs/transport/can.md#discovery`; who may
  re-address a node is CBUS-12.
- ✅ **CBUS-15 The host follows a bit-rate switch of the whole bus** — `BusDiscovery::switch_bit_rate` waits for the
  shared time of a switch every node committed to and switches the host's interface with `CanBus::set_bit_rates`
  (`CanInterface::set_bit_rates`, on gs_usb and `ww_can_bus` boards), and refuses an interface that can't before
  it sends anything. The shared time is UTC or a tokio instant (`SharedClock`). See
  [the bit rate of a whole bus](docs/transport/can.md#the-bit-rate-of-a-whole-bus), `can::tests::discovery`.
- ✅ **CBUS-16 A refused bit-rate switch leaves no node behind** — Staging changes nothing: the host commits once every
  node staged the switch, finds each one again at the new bit rates, then tells them to keep those
  (`BusNode::switch_step`). A refusal or a missing answer calls it off, and a node without the keep returns after 4 s.
  `BitRateSwitch` is the host's side without I/O, `SwitchOutcome` names a node that may be behind. The losses covered
  are in [the bit rate of a whole bus](docs/transport/can.md#the-bit-rate-of-a-whole-bus), tests
  `crates/protocol/ww_chorus/tests/it/bit_rate.rs`.
- ✅ **CBUS-17 Fixed node ids** — An id a person set (`set_node_id`, a stored or a built-in one) is fixed, one the
  allocator gave may move (`IdOrigin`), and `IdPolicy` overrides either. A node listens before it uses a fixed id, and
  when another board has it, it is silent but for `Allocator::id_conflict`; `NodeDiscovery::conflict` is for its fault
  lamp. A movable id gives way to a fixed one. The host's `Roster` tells of a `SilentBoard`, and a person gives one of
  the two another id by its unique id. [Two boards on one node id](docs/transport/can.md#two-boards-on-one-node-id),
  tests `crates/protocol/ww_chorus/tests/it/discovery_host.rs`.
- ✅ **CBUS-4 Host bus client and collector** — `ww_codegen!(.., client = "bus_client")` generates the client of a
  `#[chorus_bus]` root: `bus.all().joint().freeze()`, `bus.group(..).torque().write_each(..)`, `bus.sync().step()`.
  `collect()` returns a `Collected<T>` with a result per node (ok, error, refused, missing, not a member,
  incompatible), early when all answered, else at a deadline computed from the medium; late answers are kept apart.
  Nodes without Chorus are asked over their connections. `ww bus ls` / `watch` / `call` / `assign` do it from a shell.
  Left out: streams, sinks and mounts; a warning for an error outside `#[errors(..)]`; write-each, sync and `At` in
  `ww bus call`. `wire_weaver_client` `can::bus_client`; tests `tests/chorus` (`client`), `tests/can_cli`.
  [Docs](docs/api/chorus.md#asking-many-nodes-from-a-host).
- 🧪 **CBUS-22 A bus as one hub device** — The hub opens a CAN bus once and shares it: each program gets its own answers
  by its block of request ids, and all get the events. The hub serves the allocator and gives the time. A node's key
  is `can:<bus>:<unique id>`. `CanBus::open_shared` uses the hub when one runs, as do `ww bus`, `ww list --can` and
  a connection to a node. A bus closes a linger after its last program, and before the hub exits.
  The board a bus goes through stays free for other programs: the bus is one more client of it in the hub, named
  `CAN bus <name>`. `ww_hub::bus::access` is the one place for the rights of CBUS-12. Two programs shared a real bus
  through a `ww_can` adapter. Tests: `tests/chorus` (`hub`), `tests/can_cli` (`hub` and `board`, separate processes),
  `tests/hub` (`can_adapter`).
  Missing: a connection to a node through the hub on a real bus. Left out: a bit-rate switch through the hub, a load limit per
  program, an allocator table kept over hub restarts, another heartbeat period than 1 s.
  [Docs](docs/transport/can.md#several-programs-on-one-bus).
- ✅ **CBUS-5 Bus time sync** — A time leader (the host's interface or a node) sends `TimeSync` at priority 6
  (level 7 is the stop's), 1 to 10 a second, each with the hardware time the one before started on the wire. Every node takes the
  controller's time of the start of frame and steers its shared clock with `ww_clock_fit`, the host's estimator in
  integers. The best clock is the leader and a standby takes over after 3 s, so requests at a shared time and
  bit-rate switches need no session with any node. `ww_chorus::time`, `ww_device` `Server::with_time`,
  `wire_weaver_client` `can::time::BusTime`; tests `tests/chorus` (`time`), `ww_chorus`. The precision on hardware is
  measured with CBUS-6. [Docs](docs/transport/can.md#the-time-of-the-bus).
- 🚧 **CBUS-20 TX timestamps of the FDCAN driver** — After `McanCan::with_timestamps`, `wire_weaver_can_mcan` stamps the
  frames it sends too, so a node can be the leader of its bus's time. The interrupt reads the start of a marked frame
  from canzone's TX events; `McanCan::take_lost_tx_stamps` counts the lost ones. The H7 needs a TX event FIFO in its
  layout. Host tests of the queue (`just test-can-mcan`). Missing: a run on the boards, with CBUS-6.
- 📋 **CBUS-6 Chorus on hardware** — Freeze, write-each, roll call and time sync on CAN nodes behind a USB-CAN
  bridge, with the timing checked by a logic analyzer. It also checks TR-6 on B129 nodes and the B135 bridge: edge
  filtering off (ES0548 2.15.1), frames in queue order across a count wrap, `RF0L` counted, bit timing,
  the 3-frame RX FIFO at 64 MHz, and the SocketCAN, gs_usb and `ww_can` backends
  ([what only hardware can check](docs/transport/can.md#what-only-hardware-can-check)).
- 🧪 **CBUS-7 Multicast bulk transfer** — A host sends the same bytes, such as a firmware image, once to a group or to
  all nodes, within a share of the bus. The nodes report what they miss, only that goes again, and each node ends with a
  verdict. A late or slow node has its turn after the others; a transfer can be aborted, or goes on where it stopped.
  `ww_chorus::bulk` has the messages and `BulkReceiver` (a bitmap of 16 bytes, no I/O), `ww_device` `with_bulk` on both
  servers, `wire_weaver_client` `can::bulk::BulkTransfer`. Docs `docs/api/bulk.md`, tests `tests/chorus` (`bulk`),
  conformance cases `chorus.bulk.*`. Left out: a node as the sender, a late node that takes chunks from the middle, fewer
  reports from large groups. Missing: a first run of the checks, a test on boards, the flash cost.
- ✅ **CBUS-8 Chorus decoder** — `ww bus decode FILE` shows a `candump -L` log as Chorus messages with their time, nodes,
  role, item, group and values, by the bus API's `ww_self`. Replies are named by their requests; lost, broken and foreign
  frames show in their place. `ww_chorus_decode` is the library, its `CaptureSource` takes other sources. Not there: the
  export of a logic analyzer, JSON output, the content of client-server messages. Tests `tests/chorus` (`decode`),
  `ww_chorus_decode`. [Docs](docs/reference/cli/bus.md).
- ✅ **CBUS-9 Bus load budget** — The load per bit rate, computed from the bus API before any board exists: heartbeats,
  time syncs, syncs, writes to groups and published items, each and in total, worst case and typical, and which bit
  rates fit under a limit. The rates of the messages are parameters. `wire_weaver_client` `can::budget` and
  `can::frame_time`, `ww bus budget`; tests in `wire_weaver_client` (`can::tests::budget`, against `ww_can_sim`
  traffic). Requests at a shared time count with their time. Left out: requests with replies, link sessions, items in
  resource arrays, and several messages in one CAN FD frame, which count as one frame each. [Docs](docs/reference/cli/bus.md).
- 🧪 **CBUS-10 Liveliness per role** — A role declares that its nodes publish within a period
  (`liveliness!(imu, within = 100 ms)` in the bus API), and the host flags a node that misses it, apart from missed
  heartbeats, with the time since when, and clears it. `BusApi::liveliness`, `BusDiscovery::watch_liveliness`, the
  generated bus client, `ww bus watch --api`; tests in `wire_weaver_client` (`can::tests::discovery`). Missing: the
  first check of the workspace, and a run on boards. Left out: a node outside the role's groups that never published is
  not known to have the role. [Docs](docs/api/chorus.md#nodes-that-stop-publishing).
- ✅ **CBUS-25 Limits on the bus's time and trials of a node's bit rate** — `NodeTime::set_leaders` lists the time
  leaders a node may follow, and `set_step_max` limits the step it takes while it follows one (feature `time-limits` of
  `ww_device`, both allow all by default). A refused leader or step is told by `refused_leader` and `refused_step`.
  After a real takeover, or when the node was away, any time is taken. `BusNode::set_bit_rate` is on trial like a
  switch of the whole bus: without `keep_bit_rate`, or after a restart, the node is back at its old bit rates
  (EVO-121). Flash of the limits on a Cortex-M0+: 1120 B at `fw-z`, 1672 B at `fw-3`, and 136 B of static memory. The
  trial of a node's bit rate is in every node with discovery: about 0.3 KB at `fw-z`. Left out: a list for the host (`BusTime`), a refusal that the node reports on the bus by itself. Tests:
  `ww_chorus` (`time`, `bit_rate`, `discovery`), `tests/chorus` (`time`, `bus`).
  [Docs](docs/transport/can.md#whose-time-a-node-takes).
- 🧪 **CBUS-27 One owner per role and node id** — A host announces itself once a second with its roles, allocator and time
  leader (`HostHeartbeat`); a second host takes neither the roles nor the node id, and the programs of a hub are one
  host. A node or a host gives up its id only to a second conflicting message, and counts frames from its own id
  (`CanStats::own_source`). The allocator keeps unconfirmed boards in 8 places for 5 s, and moves a board only when its
  heartbeat agrees. A starting host sends nothing but its announcement until its node id is settled, about 100 ms. A
  request to one board returns its answer as a `BoardError`, and the allocator's table follows the board.
  `ww list --can` and `ww bus watch` tell of other hosts. `ww_chorus::discovery::host`,
  `wire_weaver_client` `can::discovery`; tests `tests/chorus` (`hosts`, `hub`), `ww_chorus` (`presence`,
  `discovery_host`). Missing: a run with two PCs on a real bus. Left out: an announcement of a program without
  `BusDiscovery` and of a node with the allocator's role; forged messages that repeat.
  [Docs](docs/transport/can.md#several-hosts-on-one-bus).
- 💡 **CBUS-11 Cyphal gateway** — A role that bridges Cyphal subjects and services to Chorus roles.
- 🧪 **CBUS-12 Who may re-address a node** — Protection against mistakes and mix-ups, without cryptography: the lock of a
  node (CBUS-26), one owner per role and node id (CBUS-27), limits on the bus's time and trials of a node's bit rate
  (CBUS-25). Against an attacker who forges frames it does not protect. Missing: a run with two PCs on a real bus.
  [Docs](docs/transport/can.md#who-may-re-address-a-node).
- ✅ **CBUS-26 Lock of a node** — A locked device refuses items that leave a lasting change with `Denied`, by their effects,
  until a person opens its lock with a button or by power-on; reads, streams, daily control and stops stay free. Off by
  default. `wire_weaver::lock::NodeLock`, `ww_codegen!(.., lock = true)`, `NodeDiscovery::with_lock`, `ww api scaffold
  --lock`; tests in `tests/chorus` (`lock`), `tests/arming` (`lock_tests`) and `ww_chorus` (`discovery`). In both modes a
  lasting change to one node needs a sender with an id that waits for the reply. A credit sink asks the lock at its open
  only. On a Cortex-M0+ at `fw-z` the lock takes 764 B of flash and 28 B of static memory in a node with discovery
  (1016 B of flash at `fw-3`), and 764 B and 32 B in a server with six guarded items. A node without the lock pays about
  0.2 KB for the check that somebody waits for the answer to a lasting change.
  [Docs](docs/advanced/lock.md).
- ✅ **CBUS-13 Chorus on the blocking server** — `ww_device`'s `blocking::Server::on_bus` serves Data1 with the code of
  the async server: `with_chorus`, `with_discovery`, `with_time`, groups, staged steps and bit-rate trials, no heap.
  Left out: link sessions with several hosts or none (`with_sessions`), it holds one at a time. Tests: every scenario
  of `tests/chorus` runs on blocking boards too. [Docs](docs/api/chorus.md#without-an-async-runtime).
- ✅ **CBUS-14 Chorus on servers with `no_alloc = false`** — The table of the `chorus` argument of `ww_codegen!` has the
  same paths and sizes there; a property type with a lifetime has no size and is refused in a `WriteEach`. Tests: the
  scenarios of `tests/chorus` on `OwnedJointBoard`.
- ✅ **CBUS-24 Filters for the groups of a node** — `CanFilters::of_node` makes the controller's filters for a node, for
  all nodes and for the groups it is in; without room for all of them, for every group. Before, a node woke for the frames
  of all 30 groups. Stops share one filter for all groups, so a G0 has room for 4 groups. Tests in `ww_link` and
  `wire_weaver_can_mcan`. Measured on an STM32G0B1 on two full buses, half of the frames for another group: 1 frame lost
  in the controller in 18 s, 5076 before. [Docs](docs/api/chorus.md#filtering-in-the-can-controller).
- 🚧 **CBUS-23 Time-triggered schedule** — `schedule!` in a bus API gives each group member a slot for its values in a
  cycle of the shared clock. `ww_can_schedule` (const table, checks, hash, `frame_time`), `Server::CHORUS_SCHEDULE`;
  tests there, `tests/chorus` (`table`), `wire_weaver_evolution` (`tests::bus`). `ww_device` (feature `schedule`) sends by
  the table from a timer interrupt, which prepares each frame a lead before its slot and can wait for the start
  (`SlotInterrupt::with_start`), whose start offset can set itself by the controller's timestamps (feature `slot-servo`,
  tests: `can::schedule::tests::servo`, `tests/redundant_can` (`schedule::servo`); measured on an STM32G0B1 and an STM32H725 with one
  and two buses), on one bus or on all buses of a
  `RedundantCan` (`with_slots`), and counts what became of each slot (`Schedule::new_counting`); tests:
  `tests/redundant_can` (`schedule`), on the simulated bus with one to
  three buses. `wire_weaver_can_mcan::McanSlotTimer` is the timer on an STM32. `ww bus schedule`,
  `ww_chorus_api::SlotSchedule` and `ww bus budget` show the cycle, the counts and the load; tests:
  `tests/can_schedule_tools`, [book](docs/transport/time_triggered.md). On redundant buses a receiver without the schedule
  learns the length of the blocks from the bus, so it takes no copy that a block held back for a new frame. Limit: one that
  votes doesn't ([bounds](docs/transport/redundant_can.md#copies-that-a-schedule-holds-back)). Measured on an
  STM32G0B1 and an STM32H725 with one and two buses (`mcu/wire_weaver_can_mcan/hil_slots`). Missing: loading a table at
  run time.
  [Docs](docs/api/chorus.md#a-schedule-of-slots).

## Introspection (`ww_self`, `INT`)

- ✅ **INT-1 API model AST** with syn-style `Visit`/`VisitMut`, sent by devices as introspection data.
- ✅ **INT-2 Bundles** recording crate versions, signatures of skipped traits and types.
- ✅ **INT-3 Relocated `#[flag]` fields** in introspection data and dynamic serialization.
- ✅ **INT-4 Bit-aligned integers in `ww_self`** — `U1`..`U64`, `I2`..`I64` and nibbles are in the model (`UB` / `IB`,
  `Nibble`), and the dynamic client and Python read and write them, also as struct fields and enum payloads (with
  SW-48). The conformance matrix checks them byte for byte (TEST-23, `bits.*`, `struct.bits`, `enum.sub_byte.*`).
- ✅ **INT-16 Compressed introspection data** — `ww_codegen!(.., introspect_compression = "lz4")`
  (`GenServerConfig::introspect_compression` in `build.rs`, also in `ww api scaffold`) stores the introspection data
  LZ4-compressed at build time, at no code cost on the device; every client decompresses it. rePort's bundle shrinks
  from 14,016 to 9,697 B (-4,312 B of flash). Off by default; deflate or zstd (1.7-2x instead of LZ4's 1.3-1.45x, with a
  pure-Rust host decoder) would be another value of the same option. Tests `tests/introspect_compressed`, `ww_self`
  (`compressed::tests`); [Introspection data](docs/api/introspection.md).
- ✅ **INT-26 `char` as a built-in type** — `Type::Char` / `Value::Char` in the model; `char` in fields, method
  arguments and returns, properties and streams; the wire form is the `UNib32` of the scalar value (shrink_wrap
  SW-90), a surrogate or a value above `0x10FFFF` reads as `InvalidChar`. JSON and Python take a string of one
  character and refuse other lengths; C has `sw_read_char` / `sw_write_char`. A change to or from `char` breaks.
  Conformance cases `char.*`, tests `dynamic`, `streams` (`char_stream`), `wire_weaver_evolution`
  (`char_is_incompatible_with_every_other_type`). [Docs](docs/basic/built_in_types.md#characters).
- ✅ **INT-27 `EnumSet<E>` as a built-in type** — `Type::EnumSet` (naming the enum) / `Value::EnumSet` (the mask)
  in the model; `enumset::EnumSet<E>` of a unit-only enum in fields, arguments and properties, feature `enumset`
  of `wire_weaver`. The wire form is the `UNib32` of the mask (shrink_wrap SW-91). JSON takes a list of variant
  names, Python a `set`; a newer variant's bit is `<unknown N>`; C reads the mask as a `UNib32`. Evolution: a
  variant added at the end is compatible, removing, reordering or inserting one breaks; an enum only sets use is
  checked by these rules. Conformance cases `enum_set.*`, tests `dynamic` (`other_modes`), `wire_weaver_evolution`
  (`enum_set_takes_variants_added_at_the_end`). [Docs](docs/basic/built_in_types.md#sets-of-enum-variants).
- 📋 **INT-5 Documentation pass on `ww_self`** · `v0.5` — doc comments are missing (`TODO` in `crates/model/ww_self/src/lib.rs`).
- 📋 **INT-6 `sized` / `final_structure` on `ww_self` types** · `v0.5` — Types unlikely to evolve can be marked to make
  introspection data smaller. The choice can't be undone, so it is made per type.
- 📋 **INT-9 `TailBytes` and `TailSize` in the API model** — A user type with a `TailBytes` (SW-9) or `TailSize<N>`
  (SW-18) field can't be in an API. The crate walker doesn't find the types (`Type TailSize not found`, `Module
  shrink_wrap not found` for `shrink_wrap::tail_bytes::TailBytes`), and `ww_self::Type` has no form for them, so the
  dynamic client and Python can't read or write them. Conformance cases: `tail_bytes`, `struct.tail_size`.
- 📋 **INT-10 `#[default]` values in the API model** — The crate walker records only that a field has a default:
  `Field::default` is a placeholder `Bool(false)` (a `TODO` in `wire_weaver_core`'s `get_default_attr`). The dynamic
  client and Python therefore read a field missing from older data as its type's default: `#[default = 7] timeout: u16`
  reads as 0. Done: the default expression (literals, `None`, `Some(..)`, unit variants) is converted to a value and
  used in the dynamic decoder. `Field::default` is part of API signatures. Conformance case `evolution.new_reads_old`.
- 📋 **INT-11 Conformance cases for `Instance` and `Param`** — No property's resolved type reaches either variant
  (TEST-25). `ww_self::generics::prepare` (API-43) turns every `Type::Instance` into an `OutOfLine` reference to a
  monomorphized struct or enum before any client sees a bundle, a device's own bundle included. `Type::Param` remains
  only inside the generic definition, which nothing references after that. Done needs a conformance mode over the
  introspection bundle's own wire encoding, not over application property values as the corpus does now.
- ✅ **INT-14 JSON codec** — `ww_json` converts any value of the API model to and from JSON, never per command.
  Quantities are exact text in the field's unit (`"5 ms"`, `"25 °C"`), read back in any unit that converts exactly;
  integers beyond ±2⁵³ are decimal strings, and errors name the JSON path. The conformance corpus reads its values
  through it (`Codec::raw()`). Tests `ww_json` (`kinds`, `quantities`), `tests/conformance` (`json`); [JSON and TOML for
  any API](docs/api/json.md).
- ✅ **INT-15 JSON Schema of API items** — `ww_json::schema` builds a JSON Schema (draft 2020-12) of every method's
  arguments and result, property, stream item and stream function from the API model, matching what the INT-14 codec
  writes and accepts; quantities carry `x-unit`, `x-min` and `x-max`. Every value the codec writes for the conformance
  corpus validates against its schema. Tests `ww_json` (`schema`), `tests/conformance` (`json`); [JSON and TOML for any
  API](docs/api/json.md).
- ✅ **INT-18 TOML codec** · `v0.5` — `ww_json::toml` converts API values to and from TOML with INT-14's rules, through
  `toml_edit` without serde. `decode_onto` reads a settings file as changes over a base value, and `write_onto` writes
  changes back into a parsed document, keeping its comments; the markers `{ unset_to_none = true }` and `{ use_parent =
  true }` stand in for a field's value. Tests `ww_json` (`toml`, against `tests/toml_settings_api`); [JSON and TOML for
  any API](docs/api/json.md#toml).
- ✅ **INT-19 Scaled JSON output** — `Codec::scaled()` writes a `Fixed` or `Coded` quantity of an integer storage in
  the largest prefix of its unit that keeps it exact and at least 1, never above the unit itself: `"12.345 s"` for
  12 345 000 000 ns. Every text reads back into the same number; `Codec::type_schema` and its siblings describe the
  scaled form, marked `x-scaled`. Tests `ww_quantity` (`scaled`), `ww_json` (`quantities`, `schema`),
  `tests/conformance` (`json`); [JSON and TOML for any API](docs/api/json.md#scaled-output).
- ✅ **INT-31 A device sends its own API crate's definitions whole** — Introspection data leaves out only what other
  crates' snapshots have, so a host without a private API's snapshot sees the whole API. `#[ww_api_root(own_definitions
  = "left_out")]` leaves the root crate's own out too, for a board short of flash. The format is unchanged.
  [Docs](docs/api/introspection.md#leaving-out-the-devices-own-definitions); tests in `wire_weaver_core`
  (`transform/snapshot.rs`).
- 💡 **INT-7 `ww_self` strings compressed with a pre-shared dictionary** — Leaving snapshot-known traits and types out of
  introspection data partly covers this.
- 💡 **INT-8 Model enums that tolerate newer variants** — The `ww_self` enums (`Type`, `ApiItemKind`, `Fields`, ...) and
  `ww_numeric::NumericAnyType` are `no_future_version` (SW-47), so a host reading a newer model fails as a whole. With
  `Unknown` handled in every walker (visitor, signature, inline, values, compat, CLI, Python), an older host could show
  the rest of a newer device's API and mark the unknown parts.
- 💡 **INT-12 Bounds as a type of the API model** — `Type::Bounded { ty, min, max }` (like `MaxLen`), checked by every
  consumer (the generic decoder, C, Python) and shared with API-29's index bounds. Until then bounds are const arguments
  of `ww_si` markers (STD-55), and only `ww_si`-aware clients check them. A new `Type` variant needs a model version
  step.
- ✅ **INT-13 Unit definitions in the API model** · `v0.5` — Every unit, scale and origin marker an API uses carries its
  definition in `ww_self` (`MarkerDef`), so clients know a user crate's units (`unit!`, `scale!`, `origin!`) without a
  built-in table and convert between them exactly (`ww_self::units`). Older clients skip it, and firmware pays only
  introspection bytes for the crate's own markers (`Rpm` 22 B; TEST-27). Conformance cases `model.marker_def.*` and
  `model.item_struct_extra.*` (C: API-26). Levels (STD-67), kinds (STD-68) and sentinels (STD-66) append their
  `MarkerDef` variants when their markers exist. [Units in the API model](docs/std_library/units_in_the_model.md).
- ✅ **INT-17 Identity name of a renamed resource** · `v0.5` — `ApiItem::identity` holds the name a resource had on the
  oldest line of its `#[moved_from]` chain (EVO-40), so a renamed resource's tape tracks keep their ids (ww_tape
  name-path identity). Bundles without a rename keep their bytes. Only renames within one trait are covered: a move to
  another trait keeps the name, and its path prefix is a follow-up. Test `thermo` `every_line_dynamically`.
- ✅ **INT-20 Default value of a `Result`** — `ValueOwned::default` of a `Result` is `Ok` with the default of its ok
  type, a value that writes, so a form or a sample of any return type starts from a success. Test `ww_self`
  (`value::tests::default_of_a_result_is_ok`).
- ✅ **INT-21 Default value of an `AnyQuantity`** — `ValueOwned::default` of exact_units' `SIExpr` is the dimensionless
  `Ratio` in full, so an `AnyQuantity` defaults to 0, not to an unnamed unit no reader takes. A ratio written as
  text (`0`, `5 %`, `3 ppm`) reads back as an `AnyQuantity`. The default is in the form a host writes: the unit by
  reference when the bundle lists `Ratio`, the number of any `ww_si` quantity an `i32`, so its JSON reads back to the
  same bytes. Tests `ww_json` (`default_any_quantity_writes`), `ww_quantity` (`parse_quantity` tests).
- ✅ **INT-22 Hosts resolve a device's bundle by hash** — A device built with introspection off sends only its API
  hashes; hosts find the bundle by hash (`Resolver::device_bundle`) in `bundles/` files named
  `<crate>_<x>_<y>_<z>.<hash>.swb`: embedded sets (`snapshot_set!`), named directories, the cache (codegen and
  downloads write it), a crate's `api_snapshots/bundles/` in Cargo's sources or a fetched archive. Every read checks
  the bytes against the hash. A connection asks the device before the `CARGO_HOME` scan and the fetch
  (`Resolver::device_bundle_nearby`); docs it lacks are searched in the background for the next connect. Replaces the RON registry files. Tests `introspect_by_hash`, `ww_snapshots`
  (`bundles`, `a_device_bundle_is_found_by_hash_through_the_chain`, `the_crates_checked_bundles_are_kept`).
  [Introspection data](docs/api/introspection.md#api-hashes-and-the-cache).
- ✅ **INT-25 Clock text for times** — A quantity of seconds in `ww_json` reads `3:31:15`, `3:31:15.250` and `31:15`
  exactly into its scale (a fraction the scale cannot hold is refused, never rounded); `ww_json::clock_text` writes
  it, and so does a codec made with `Codec::clock()` for every time it writes; the schema says the forms. Tests `ww_json` (`quantities`, `schema`); [JSON and TOML for any
  API](docs/api/json.md#clock-text).
- ✅ **INT-28 Strict units in ww_json** — `Codec::strict_units()` refuses a plain number, or a string holding only a
  number, for a quantity whose unit has a symbol, and names the unit expected (`` `5` is a number without its unit:
  write it with one, e.g. `5 s` ``). For files a person writes, such as settings levels. A ratio's plain number is the
  ratio itself; clock text and the output are unchanged; the codec's schemas say a plain number is not accepted. A
  count (`Index`, `IndexFrom1`, `Seq`) whose `Of` names a unit is the same: always written with its symbol (`3
  sample`, not only under strict), so a settings file the codec writes reads back under strict too
  (P2401#14dec-2328); a count with no named `Of` has no symbol to require and stays a plain number either way; the
  non-strict reader still takes a named count's old plain form. Tests `ww_json` (`toml`, `quantities`, `schema`:
  `strict_*`, `counts_write_their_named_unit`); [JSON and TOML for any API](docs/api/json.md#units-required).
- ✅ **INT-29 Quantity text in another unit of its quantity** — Text input of a quantity (`ww_json`, the dynamic
  client, Python) takes any unit of the same quantity, not only prefixes of its own: `"1 d"` into `Hours<u16>` is 24 h,
  `"2 min"` into `Secs<u16>` is 120 s. The write converts exactly or refuses with the reason (`"90 s"` is no whole
  number of minutes). The kind counts, not only the dimension: a becquerel is no hertz, a radian no ratio
  (`ww_quantity::same_quantity`). Tests `ww_quantity` (`text_in_another_unit_of_the_quantity`), `ww_json` (`toml`,
  `quantities`); [JSON and TOML for any API](docs/api/json.md#quantities).
- ✅ **INT-30 Whole numbers in the narrowest type** — A host writes a whole number of a quantity in the narrowest
  number type that holds it, as a typed client does: `120 Ω` is a `u8`, `-300` an `i16`. A firmware enables only the
  number types it uses (ww_numeric's features, `u8` always), so an `i32` was refused with `ArgsDesFailed` by a device
  built without it. Text (`ww_json`, the dynamic client, `q!(..)`), Python's numbers and the default of a quantity go
  through `ww_quantity::whole_number`; Python's floats through `float_number`. Tests `ww_quantity`
  (`whole_numbers_take_the_narrowest_type`), `ww_json` (`quantities`).
- 📋 **INT-23 Bundles from the firmware ELF** — The build keeps the bundle in a non-allocated `.ww_self` section of the
  ELF; `ww api bundle add ELF` and `ww api bundle keep` put it into the cache or a crate's `api_snapshots/bundles/`.
- 📋 **INT-24 Bundle mirror** — An online mirror of bundles by hash, the last source of the chain. Publishing to it and
  fetching from it is a trust boundary: design and security pass first.

## Evolution, versioning and compatibility (`EVO`)

- ✅ **EVO-80 Snapshots resolved by crate name and version** · `v0.5` — Every crate keeps its own `api_snapshots/`, and
  `ww_snapshots::Resolver` finds a snapshot by crate name and version: in sets embedded at build time, directories the
  caller names, the cache `~/.wire_weaver/snapshots/`, Cargo's sources on disk, and last a fetch from crates.io or the
  crate's repository (hosts only, `WW_OFFLINE=1` turns it off; `wire_weaver_client`'s `snapshot_fetch` feature, off by
  default, the only one that links TLS). The packages of Cargo's finished git checkouts are kept in the cache
  (`snapshots/cargo_checkouts.txt`), so a miss reads no manifest twice. Every file is checked and bounded, and a
  definition is put back only when its shape signature matches what the device sent; a value with no definition
  anywhere is `ww_self::Value::Opaque`, printed by `ww` with a hint and refused when sent. `just save-snapshots`
  saves `ww_global`, `ww_tap` and `ww_stdlib/*` in place; exact_units keeps its snapshot in its own repository. Docs
  `docs/evolution/snapshots.md`; tests `ww_snapshots`, `tests/stdlib_evolution` (`snapshots_can_be_inlined`,
  `superseded_definitions_load`, `signatures_from_before_marker_definitions`), `ww_snapshots`
  `finished_checkouts_are_read_once_through_the_index`, `wire_weaver_client` `compat`, `ww_self`
  `generics::instance_of_skipped_definition_stays`.
- ✅ **EVO-105 Cached snapshots in binary form** — The cache `~/.wire_weaver/snapshots/` keeps snapshots as `.sws`
  files: model format, length, the RON header's hash and a SHA-256 over all of it, then the shrink_wrap bytes, so a
  read is a decode instead of a RON parse (learning a keyboard's API with no learned record: 17 ms to 8.8 ms on an
  M1). A `.ron` an older build put there is read and rewritten; committed `api_snapshots/` stay RON. A damaged or
  other-format file counts as none and is replaced. See `docs/evolution/snapshots.md`, `ww_snapshots::file`
  `parse_binary`, tests `a_ron_snapshot_in_the_cache_is_rewritten_in_binary_form`, `a_crate_is_copied_in_binary_form_once`.
- ✅ **EVO-106 A Chorus `At` carries a `UnixMicros<u64>`** — Wire break of `ww_chorus::ChorusMessage::At`, before any
  release has a Chorus node: its time was a `ww_si::Second`, which names a prefix and a number type on the wire and
  could be a float. A node compares it with its clock as it is, and it is the type of API-66's `RequestKind::At`.
  Conformance case `chorus.at`; the nodes are CBUS-3.
- ✅ **EVO-108 Lookups by signature read each snapshot once** · `v0.5.x` — `Resolver::by_signature` remembers what
  it found for the process and keeps it in the definition cache, so the next process reads no snapshot for it. A
  miss lasts one `inline_skipped` run: a device that connects again finds a snapshot saved meanwhile, and the
  places of one API that name the definition cost one search. `Resolver::superseded` remembers hits only. A lookup
  through every source parses each distinct file once: Cargo's checkouts hold the same snapshot many times. Decoding
  a b200 device's API in the next process: 111 ms to 71 ms (alma-2tv, warm page cache). Tests `ww_snapshots`
  `identical_snapshots_in_checkouts_are_parsed_once`, `a_definition_found_by_signature_is_kept`,
  `a_missed_definition_is_found_once_saved`, `a_missed_definition_is_looked_for_once_per_run`.
- ✅ **EVO-109 No `CARGO_HOME` scan for path crates** · `v0.5.x` — `Resolver::with_path_crates` names crates the
  caller has from a path: no lookup of them, also through a fallback, scans `CARGO_HOME`'s checkouts, whose crates of
  that name belong to other projects. The evolution checker names its walked crates outside `CARGO_HOME`
  (`ww_snapshots::cargo::path_crates`); a miss of a narrowed lookup is not remembered by the fallback. Test
  `shared_dependency_type_is_named_once_for_every_item_it_reaches`: 3.0 s to 0.05 s. Tests `ww_snapshots`
  `a_path_crate_is_not_looked_for_in_other_projects_checkouts`, `path_crates_are_the_crates_outside_cargo_home`.
- 🧪 **EVO-110 `DeviceInfo::rx_frames`** — A field appended to `ww_link::DeviceInfo` for TR-37, wire line `w1.3`: a
  `u8`, 0 where a device doesn't send it, so older hosts and devices keep working. Conformance case
  `device_info.rx_frames`. Open: the first check, and the case's golden bytes.
- ✅ **EVO-111 Catch-all of a kept definition** · `v0.5.x` — A kept definition (EVO-68, EVO-67) is the bytes its
  signature hashes, which leave out an enum's `future_version` and a marker's definition (INT-13). They are kept beside
  it in `<name>.leftout` (`ww_self::left_out`) and put back on load, so a variant added to a dependency's enum with a
  catch-all is compatible. A companion file, not `index.toml`: the definition cache, fetched archives and embedded sets
  have no index. Without a record it still reads as not recorded. `ww api save`, `ww api keep-superseded` and codegen
  write it. The kept definitions of this repository have theirs from git history, but for two of `ww_timebase::Clock`
  whose old snapshots can't be read whole any more. Tests `wire_weaver_evolution`
  `variant_added_to_a_kept_enum_with_a_catch_all_is_compatible`, `.._without_a_catch_all_breaks`,
  `.._without_a_record_is_not_guessed`, `a_kept_definition_gets_its_missing_record`; `ww_self`
  `a_catch_all_left_out_is_kept_beside_the_entry`; `ww_snapshots` `a_superseded_definition_is_copied_with_its_record`,
  `a_fetched_definition_has_its_record`.
- ✅ **EVO-113 Each link message tells its direction** · `v0.5.x` — Wire break of `ww_link`, line `w2.0`, generation 2:
  a device sends its data on Data2 (requests stay on Data0) and has its own `DevicePing` and `DeviceLoopback`, and a
  `Disconnect` ends with its sender's role. `sender_of` reads the role of any message; each side drops its own role's
  before it touches a session. Two nodes can hold sessions both ways under one node id, as CLT-14 needs.
  `ww_client_server` stays on `w3`: its bytes don't change. No conformance case changes. Tests `wire_weaver_client`
  `can::tests::both_ways`, `ww_device` `what_a_device_sends_touches_no_session`. See
  [Who sent a message](docs/advanced/link_layer.md#who-sent-a-message).
- ✅ **EVO-116 `ww_arming` on `w1`** · `v0.5.x` — Wire break of the trait `Arming`, which no device uses yet: `arm`
  returns `Granted`, a missed ping, a lost program and a person's stop are three reasons, `EndRecord` has the steps and
  whether the outputs were kept, and `ArmState` has the time in force and ages. Wire line `w1.0` with a snapshot, checked
  by `tests/stdlib_evolution`. Conformance cases `arming.*`.
- ✅ **EVO-117 A mount slot counts its loads** · `v0.5.x` — `MountPresence::Up` gets `load` at its end, a counter that
  wraps, `None` for a slot that doesn't count. An older device's presence reads as `None`, and an older client skips the
  field; its Rust variant has a field more. Conformance cases `api.mount.presence.up_*`.
- ✅ **EVO-118 A property gains `+observe` as an addition** · `v0.5.x` — A new wire revision, not a break: the slots of
  an update are item indices, and an older device refuses only that property. `ww api check` says so in words, link
  setup accepts the device. Clients name the refused properties (`Observer::refusals`), and observing nothing else is
  `Error::Unsupported` instead of silence. Losing `+observe` and another `+batched` stay breaks.
  [Streams and properties](docs/evolution/rules_api.md#streams-and-properties), tests `tests/observe_gained`,
  `wire_weaver_evolution` `tests::observe_gained`.
- ✅ **EVO-119 The hold requests removed** · `v0.5.x` — Wire break of SRV-118 only, without a new line: a level is armed
  through the trait `ww_arming::Arming` (SRV-122), whose calls are ordinary ones. Number 0 of `ExtendedKind`, the error
  sites 81 and 82 and id 11 of `ww_hub_api`'s `Hub` stay reserved, so a device answers an older host's hold with
  `OperationNotSupported`, and links between old and new sides still open. The eleven conformance cases
  `client_server.request.hold_*` and `client_server.hold.*` are withdrawn; `client_server.request.hold_of_an_older_host`
  keeps the bytes of one. `ww_client_server` goes to 0.3.0 and stays on w3.3 (EVO-120); its 0.2.0
  snapshot keeps the hold types.
  Tests: `tests/arming` `the_hold_requests_of_an_older_host_are_not_supported`, `tests/hub_reconnect/tests/skew.rs`.
- ✅ **EVO-120 Types that leave with a removed variant** · `v0.5.x` — A removed type that only a removed variant used,
  directly or through other removed types, keeps the wire as the variant does: the enum's catch-all takes it. It breaks
  the crate alone (`Rule::TypeOfRemovedVariant`). A type that a trait, a settings group or a staying type uses, or that
  nothing in the crate names, still needs a new wire line, unless `[package.metadata.wire_weaver.removed_with]` says
  that it left with the variant, as an answer does. [Rules](docs/evolution/rules.md#unsized-types), tests
  `wire_weaver_evolution` `tests::removed_types`.
- ✅ **EVO-121 A node's bit rate set on trial** — Wire break of CBUS-25: `BusNode::set_bit_rate` no longer stores the bit
  rates, the new item 5, `keep_bit_rate`, does. An older node stores them at once and ignores `keep_bit_rate`; a newer
  node with an older host returns after 4 s. The bytes of all other items stay. [Docs](docs/transport/can.md#the-bit-rate-of-one-node).
- ✅ **EVO-122 The announcement of a host on a bus** · `v0.5.x` — `ChorusMessage` gets the kind 13, `Host` (CBUS-27).
  Older nodes and hosts skip it as an unknown message, so old and new ones work on one bus; an older host announces
  nothing, so a newer one doesn't see it. Conformance case `chorus.host`.
- ✅ **EVO-74 Root items for traits in a `pub mod`** · `v0.5` — A `#[ww_trait]` in a `pub mod` at any depth gets its own
  root item in a whole-crate snapshot, as types do (API-46), so other crates can name it (`a_crate::SubTrait`, as in
  `tests/io_can_group_api`'s `ww_impl!(can: ww_can_bus::CanGroup)`). Test `wire_weaver_core`
  `a_subtrait_moved_into_its_own_module_is_still_a_root_item`.
- ✅ **EVO-75 Definitions compared wherever the source declares them** · `v0.5` — Moving types or a `#[ww_trait]`
  (EVO-74) from `lib.rs` into a `pub mod`, re-exported at the same paths, is no change for `ww api check` and `ww api
  save`: both compare definitions in a canonical order (`ww_self::order::canonical_order`). The walker's own order
  stays, so no saved snapshot, introspection data or wire byte changes. Test `wire_weaver_evolution`
  `moving_definitions_into_modules_changes_nothing`, `docs/evolution/checker_tool.md`.
- ✅ **EVO-77 Crate snapshots in a stable order** · `v0.5` — A crate snapshot is saved in EVO-75's canonical order, so
  moving code between files or reordering it doesn't make a saved snapshot stale. Device introspection data keeps the
  walker's order, so generated code and wire bytes don't change; `ww api save` writes a snapshot saved in another order
  once more (`reformatted`). Tests `wire_weaver_evolution` `snapshot_does_not_depend_on_layout_or_item_order`,
  `snapshot_in_another_order_is_saved_again_once`, `moving_definitions_into_modules_changes_nothing`;
  `docs/evolution/checker_tool.md`.
- ✅ **EVO-1 Evolution rules** — Crate layers and version bumping, in `docs/evolution/rules.md`, `rules_api.md` and
  `rules_settings.md`.
- ✅ **EVO-2 SHA signatures** of APIs and types — A signature hashes only the major version (or `0.minor`) of a crate,
  not the whole version.
- ✅ **EVO-3 Crate version recorded in bundles**.
- ✅ **EVO-5 API snapshots of `ww_global` and `ww_stdlib`** — Each crate keeps its snapshots in its `api_snapshots/` (`ww
  api save`). Codegen leaves their definitions out of introspection data, and the client puts them back from the
  snapshots it finds (EVO-80).
- ✅ **EVO-6 Evolution checker and report** — `ww api check` and `ww api diff` (`docs/evolution/checker_tool.md`).
- ✅ **EVO-9 Skipped definitions from another revision** · `v0.5.x` — A device built from another revision of an
  unpublished crate still connects: codegen keeps every definition it leaves out of introspection data in
  `~/.wire_weaver/definitions/`, and a host that lacks one in its snapshots takes it from there and compares it by the
  evolution rules, with a warning. A definition found nowhere is an error that names both signatures and the fix, in the
  Rust client, `ww` and Python. `#[cfg]` enum variants don't change signatures. Docs
  `docs/nomicon/model_cache.md#what-a-host-does-with-it`; tests `wire_weaver_client` `compat::tests::other_revision`,
  `tests/cfg_variants`.
- ✅ **EVO-11 Evolution check at commit time** — An API crate runs the checker from its own `tests/evolution.rs`
  (`Check::new(env!("CARGO_MANIFEST_DIR")).strict(true).assert()`), so `cargo test`, CI and a pre-commit hook check with
  the checker its lock file pins. The checker, `wire_weaver_evolution`, is a light crate that parses the API from
  source; a failed check names the broken rule with its docs section and the version to bump to, and strict mode fails a
  crate without snapshots. `ww api check --strict` runs the same library. Template setup (test, just recipes, CI step,
  pre-commit hook) in `docs/evolution/checking_every_commit.md`; `examples/blinky_api` uses it.
- ✅ **EVO-12 Current version's snapshot required** — `Check::require_current(true)` (and `ww api check
  --require-current`) fails when the crate's current version has no snapshot or the source differs from it, and checks
  the bump from the previous version's snapshot, so a version can't ship without its snapshot. The API crate's own test
  saves it (`WW_API_SAVE=1 cargo test --test evolution`, `Check::save`); `ww api save` refreshes the current version's
  snapshot too, never an older one. Docs `docs/evolution/checking_every_commit.md`; tests
  `crates/model/wire_weaver_evolution/tests/check.rs`.
- ✅ **EVO-10 The `Unknown(u32)` catch-all in the checker** — The evolution checker, the client's run-time compat check
  and the dynamic decoder know an enum's `#[future_version]` catch-all (SW-47, `ww_self::ItemEnum::future_version`). A
  variant appended to such an enum is compatible, an inserted or reordered one is reported as moved, and without the
  catch-all a new variant stays breaking; a snapshot saved without the field counts as without the catch-all until saved
  again (EVO-13). Docs `docs/evolution/rules.md#unsized-types`; test `wire_weaver_evolution`
  `enum_variant_appended_to_the_catch_all`.
- ✅ **EVO-13 No API bump or re-save after a wire_weaver upgrade** — A model field that an older wire_weaver didn't write
  into a snapshot (`ItemEnum::future_version` before EVO-10) is left out of the comparison, and the checker says so, so
  unchanged source doesn't count as changed and `require_current` passes. This holds for every later model field without
  a list of fields or versions, also a non-`Option` one (DER-17). Docs
  `docs/evolution/checking_every_commit.md#the-current-versions-snapshot`; tests `crates/model/wire_weaver_evolution/tests/check.rs`,
  with G0's old-format snapshots as a fixture.
- ✅ **EVO-76 Priority in 3 bits plus a reserved bit** · `v0.5` — **Wire break** of `ww_client_server`'s `Request`: the
  `priority` nibble becomes `priority: U3` and `reserved: bool`, the same 4 bits after `seq`. `wire_weaver::Priority`
  has 8 levels, as many as CAN and Cyphal carry in a frame's ID, so a bus medium maps it without loss (TR-27); `URGENT`
  is 4 and up, and the reserved bit is written `false` and ignored on read. The first bit field links shrink_wrap's word
  read (`take_in_word`, `load_be32`, `read_un32_latch`) into a server without one; on the one-method Cortex-M0+ floor
  (`just flash-budget`, whole image) that is 12558 → 12818 B at `fw-z` sync (+260), 13474 → 13778 B async (+304), and
  16794 → 17106 B / 17614 → 18030 B at `fw-3` (+312 / +416). An image that already reads bit fields (4 observed
  properties) moves by -60..+72 B. Conformance cases of `Request` carry `"wire_change": "EVO-76 / ..."`; tests
  `wire_weaver` `priority::tests::eight_levels_upper_half_urgent`, `ww_device` `replies_flushed_by_priority`,
  `wire_weaver_client` `flush_e2e_tests`, `core::tests::urgent_request_flushes_at_once`; docs [latency and
  priority](docs/advanced/framer.md#latency). No device or host uses the format.
- ✅ **EVO-81 One byte less for an empty multi-request argument list** · `v0.5` — A wire change of `ww_client_server`'s
  `Request`, not a break: the borrowed writer leaves out the padding byte of an empty `MultiArgs` list (SW-81), as the
  owned writer does. `MultiArgs` is size-delimited, so every reader reads both forms as the same request; the line stays
  `w1.0`, with no generation bump. The dispatch golden `multi.multi_call` carries `"wire_change": "EVO-81 / ..."`; tests
  `dispatch_golden` `multi_empty_args_old_and_new_bytes_read_the_same`, `multi_call_old_request_gets_the_new_reply`,
  `empty_user_bytes_event_unchanged`.
- ✅ **EVO-82 Model format named in snapshot files** · `v0.5` — `ww_self::VERSION`, written into every bundle, is the
  format of the API model and moves with every change of its shape; test `ww_snapshots` `model_format_frozen` fails when
  the shape changes without a new `VERSION`. `ww_snapshots` and the checker refuse a snapshot file of another format
  before reading it and name the step that saves it again, instead of a RON error or a hash mismatch. Every stored
  snapshot is in format 0.4.0, and no device or host depends on an older one. Docs
  [snapshots](docs/evolution/snapshots.md#model-format); tests `crates/model/ww_snapshots/tests/model_format.txt`,
  `wire_weaver_evolution` `old_format`.
- ✅ **EVO-86 A crate's own snapshot embedded** · `v0.5` — `own_snapshot!()` in `ww_api`'s prelude gives a types crate (an
  API crate, or plain wire types with no root) `SNAPSHOT_BUNDLE` and `SNAPSHOT_API_HASH`, read from its own saved
  snapshot when it compiles: no build script, no walk of other crates' source, the same bytes as a path, git or
  crates.io dependency. Other crates' types stay named by crate, version and signature. A missing snapshot is a compile
  error naming `ww api save`; `root = ".."` picks one root of a crate with several. Docs
  [snapshots](docs/evolution/snapshots.md#embedding-a-crate-s-own-snapshot); tests `tests/own_snapshot`,
  `wire_weaver_derive` `own_snapshot::tests`.
- ✅ **EVO-89 A crate's bundle made from its source embedded** · `v0.5` — `source_bundle!()` in `ww_api`'s prelude
  gives a crate `SOURCE_BUNDLE` and `SOURCE_API_HASH`, made from its source when it compiles, with the definitions of
  other crates walked from their source and put back in-line: a reader decodes values with it alone, also between two
  releases. Every crate is read at the commit its build's `Cargo.lock` pins, checked against what Cargo compiled, also
  as a git dependency of another workspace. `root = ".."` picks one root of a crate with several. Docs
  [snapshots](docs/evolution/snapshots.md#embedding-a-bundle-made-from-the-source); tests `tests/source_bundle_api`,
  `wire_weaver_core` `inlined::tests`.
- ✅ **EVO-114 The bundle of one type embedded** · `v0.5` — `type_bundle!(crate::settings::Text)` in `ww_api`'s prelude is
  a `&'static [u8]` expression: a bundle with only what one struct or enum reaches, in-line and with docs, made from the
  source as EVO-89's is. Its root names the type and has no items; `ApiBundleOwned::described_type` finds it, and
  `ww_json` reads and writes the type's values with it alone. A path not from the crate root, a type of another crate
  and one with parameters are compile errors. Docs
  [snapshots](docs/evolution/snapshots.md#embedding-the-bundle-of-one-type); tests `tests/source_bundle_api`,
  `wire_weaver_core` `inlined::tests`, `wire_weaver_derive` `type_bundle::tests`, `tests/derive_compile_fail`.
- ✅ **EVO-115 Warning for the last number of an enum** · `v0.5` — `ww api check` warns when an ordinary variant takes the
  last number of an enum with a fixed-width `ww_repr` (`u1` to `u16`, `nib`) and the snapshot doesn't have it: such an
  enum never gets another variant. A last variant whose only field is an enum that can grow is fine, whatever its name. A
  new enum is warned about only when it is full and has three bits or more. A note tells when at most an eighth of the
  numbers is left. `#[full_enum("reason")]` silences both, and no verdict changes. Docs
  [rules](docs/evolution/rules.md#the-last-number-of-an-enum); tests `wire_weaver_evolution` `tests/check.rs`
  (`last_number_taken_is_warned` and those after it), `wire_weaver_core` `full_enum::tests`, `wire_weaver_derive`
  `full_enum::tests`, `ww_api` `tests/full_enum.rs`.
- ✅ **EVO-90 Snapshot sets embedded in rustc** · `v0.5` — `ww_api::snapshot_set!()` gives an application the
  `ww_snapshots::Set` of every crate its build's `Cargo.lock` lists that has `api_snapshots/`, read and checked when
  it compiles, by the lock rustc's view of the build confirms. `siblings_of = ".."` adds the crates at the top of a
  package's repository (the whole standard library). Docs
  [snapshots](docs/evolution/snapshots.md#embedding-snapshots-in-an-application); tests `tests/snapshot_set`.
- ✅ **EVO-91 A crate's wire version made in rustc** · `v0.5` — `source_bundle!()` also gives `SOURCE_WIRE`, an
  `Option<ww_version::WireVersion>`: the line the crate's `Cargo.toml` declares (the API root's with `root = ".."`),
  as `ww api check` reads it, `None` without one. `ww_api::wire_version!()` reads the same line as a `WireVersion`
  for a crate without `source_bundle!()` (one with `own_snapshot!()`), and refuses a crate that declares none. A
  writer passes either to a tape's `TypeRef::wire`; they replace a hand-written `VERSION`. A line that does not read
  is a compile error. Docs [snapshots](docs/evolution/snapshots.md#the-crate-s-wire-version); tests
  `tests/source_wire_api` (`w1.2`), `tests/source_bundle_api` (`w0.0`), `tests/derive_compile_fail`,
  `tests/dev_dep_paths_api` (`ww_version` a dev-dependency only), `wire_weaver_derive` `source_bundle::tests`,
  `wire_version::tests`, `crate_paths::tests`.
- ✅ **EVO-93 A source bundle of an API with a mount slot** — `source_bundle!()` on an API with `mount!` puts back
  `ww_api::mount::MountPresence` and the `ww_version::FullVersion` it holds, though the API itself never names
  `ww_version`: the crates a walked dependency names are walked in turn when a signature needs their definitions.
  Tests `tests/source_bundle_mount_api`.
- ✅ **EVO-96 `ErrorKind::Denied` carries a reason** — `ww_client_server`'s `ErrorKind::Denied` holds an optional
  reason (SRV-94), appended with a default. A server's old bytes read as no reason, and an old client reads the new
  ones as `Denied`; encoding no reason now writes its flag, one byte more. Conformance cases
  `client_server.error.denied*`.
- ✅ **EVO-97 `#[moved_from]` on a type or a marker** — `#[moved_from(old_crate::path::Name)]` on a struct, an enum
  or a unit marker's line (exact_units UNIT-23) names where it was before it moved to another crate or was renamed:
  `ww api check` and `ww api diff` compare the two as one type by their shapes, so changed bytes stay a break, and a
  renamed own type is reported as a rename. The moves are kept in the snapshot (`ApiBundle::moved_types`, model
  0.10.0). [Moving or renaming a type](docs/evolution/rules_api.md#moving-or-renaming-a-type), tests
  `wire_weaver_evolution` `tests::moved_type`.
- ✅ **EVO-101 Typed common-error details on the protocol** · `v0.5` — The wire change of SRV-98: `ww_client_server`
  goes to line `w3.0` (`GENERATION` 3), so hosts and devices of line 2 refuse each other at link setup. Text details
  keep their bytes (`client_server.event.common_error`); a typed one, `common.detail.typed`, an older host would
  misread. No device or host uses the format.
- ✅ **EVO-98 Builds see a snapshot that changed** — Codegen and `snapshot_set!()` make the crate depend, through
  `include_bytes!`, on each snapshot or bundle they read and on `api_snapshots/index.toml` of every directory they
  looked in. `ww api save` writes that index (files and their SHA-256), so a changed, removed or newly saved snapshot
  compiles the crate again; `ww api check` fails on an index that doesn't match its directory. [The index of a
  snapshots directory](docs/evolution/snapshots.md#the-index-of-a-snapshots-directory), tests `wire_weaver_core`
  `introspect`, `wire_weaver_evolution` `a_hand_copied_snapshot_fails_the_check_until_saved`,
  `every_snapshot_directory_has_a_current_index`.
- ✅ **EVO-103 `shrink_wrap::ArrayVec<T, N>` in APIs** — The crate walker reads `ArrayVec<T, N>` as a
  `MaxLen<Vec<T>, N>`, the same bytes, as it reads `ArrayString<N>` as a `MaxLen<String, N>`: snapshots, `ww api
  check`, generated servers and clients, the dynamic client, and Python take it, and more than `N` items fail to read
  with `MaxLenExceeded`. A struct or enum declared without a lifetime is named without one in generated code, also
  when its fields are `ArrayVec` or `ArrayString`. [Owned lists and strings without an
  allocator](docs/advanced/bounded_values.md#owned-lists-and-strings-without-an-allocator-arrayvect-n-and-arraystringn),
  `tests/array_vec`, conformance cases `array_vec.*`, `struct.owned_bounded`.
- ✅ **EVO-104 `Verbatim<T>`, a value kept as written** — `ww_api::Verbatim<'i, T>` and `VerbatimOwned<T>` hold the
  bytes of an `Unsized` `T` and decode them on `read()`, so a hashed or signed record is checked, stored and passed on
  as received. The same wire shape as `T`: the crate walker reads it as `T`, so snapshots, API hashes and the evolution
  check see `T`, and no conformance case is new. Only in a field of a struct or an enum; a `T` that is not `Unsized`
  doesn't compile. [Hashed and signed records](docs/evolution/rules.md#hashed-and-signed-records), tests
  `crates/model/ww_api/tests/verbatim.rs`, `crates/model/wire_weaver_evolution/src/tests/verbatim.rs`, `tests/generics`
  (`verbatim_field_arrives_as_written`).
- ✅ **EVO-99 Settings records stored only on a stable wire line** — `#[derive(Settings)]` reads the wire version
  from the `Cargo.toml` of the crate it compiles in and refuses at compile time a group whose crate is on the design
  line `w0` or declares no wire version; the error names the crate, its version and its wire version, and points at
  [Calls and stored values](docs/evolution/versions.md#calls-and-stored-values). Tests `ww_settings_derive`
  `a_group_on_the_design_line_is_refused`, `a_group_without_a_wire_version_is_refused`,
  `a_group_on_a_stable_line_compiles`, `tests/derive_compile_fail` `settings_undeclared`.
- ✅ **EVO-88 Crates without a wire line compared by their definitions** · `v0.5` — A dependency's trait or type
  from a crate that declares no wire version, at crate versions that are not protocol compatible (ww_tape 0.17.4 and
  0.19.0), is compared by its two definitions: from the snapshots of both versions or the source's definitions, by the
  evolution rules. An unchanged type is no break; a changed one breaks at the field. Only a definition not known on one
  side is refused by the crate versions. `compat.rs` `check_same_origin`, `Origin::ByDefinition`;
  `tests/wire_lines.rs`.
- ✅ **EVO-87 Settings groups checked against their snapshot** · `v0.5` — Snapshots keep each
  `#[derive(Settings)]` group (slots, retired slots, defaults as text), and `ww api check`, `ww api diff` and a crate's
  evolution test compare them slot by slot: a removed slot not retired, a retired slot reused or un-retired, or a type
  change the type can't take fails on `w1`; a changed default is a note. A crate on `w0` with settings groups is
  refused by `ww api check` and `ww api save`, and `#[derive(Settings)]` does not compile its groups (EVO-99).
  `docs/evolution/rules_settings.md`, `tests/settings_evolution`, `wire_weaver_evolution`
  `settings_groups_on_the_design_line_are_refused`.
- ✅ **EVO-85 `RequestContext::forwarded_for`** · `v0.5` — A wire addition to `ww_client_server`, not a break: the
  request context ends with an optional `ForwardedPeer` (unix uid, gid and pid, a key, an address, or `Unknown`), which
  a mount forwarder fills in (SRV-79). An older reader skips it, and a context without it keeps its bytes
  (`elide_defaults`, SW-85). Conformance cases `client_server.request.context_forwarded_*`.
- ✅ **EVO-84 Request context on the wire** · `v0.5` — A wire change of `ww_client_server` (line `w2.1`) behind SRV-47:
  the reserved bit after `Request::priority` flags an optional `RequestContext` (trace, deadline), and
  `RequestKind::Cancel` and the error kinds `Denied`, `DeadlineExceeded`, `Cancelled` and `Internal` are appended. A
  request without a context keeps its bytes, and both sides announce in link setup what they read
  (`device_info.request_context`, `link_setup.model_wire`). The sealed case `client_server.request.highest_reserved`
  reads as a context (`wire_change`), and the sealed `link_setup.wire_version` is decode-only. Conformance cases
  `client_server.request.context_*`, `.cancel`, `client_server.error.denied` and the three after it.
- ✅ **EVO-83 `ErrorKind::Overloaded`** · `v0.5` — A wire addition to `ww_client_server`, not a break: a host server
  (SRV-12) answers `Overloaded` (request site `err_seq::REQUEST_OVERLOADED`, 63) when it refuses a request for its load
  before any handler runs. An older host reads it as `ErrorKind::Unknown` and fails the call as an internal error; a
  device never sends it, and the line stays `w2.0`. Conformance case `client_server.error.overloaded`, test
  `host_server` `a_request_past_the_servers_cap_is_answered_overloaded`.
- ✅ **EVO-78 Evolution of keyed arrays** · `v0.5` — The checker grades `keyed!`: adding one is compatible, removing one
  or keying another array is a break, and the key type is compared both ways. Across a wire break a companion follows
  its array when it moves or is renamed with `#[moved_from]`; `ww api diff` and the `ww api` trees show it (API-67).
  Tests `crates/model/wire_weaver_evolution/src/tests/keyed.rs`, the tree of `tests/keyed_api`.
  [Docs](docs/evolution/rules_api.md#keyed-arrays).
- ✅ **EVO-79 A local global-trait fixture for `tests/dispatch_golden`** · `v0.5` — The `info` resource of
  `dispatch_golden_api` is `global_fixture_api::GlobalDemo` with its own `ww_global` id, so the framework test uses no
  `ww_stdlib` API crate as a fixture. The `global.*` cases of `tests/dispatch_golden/corpus.json` carry `"wire_change":
  "EVO-79 / ..."`.
- ✅ **EVO-14 Priority nibble in `Request`** · `v0.5.x` — **Wire break** of `ww_client_server`'s `Request`: a `priority:
  Nibble` after `seq` (CLT-50), split into 3 bits and a reserved bit by EVO-76. A host and a device must both have it;
  nothing with the old layout was released. Conformance cases of `Request` carry `"wire_change": "EVO-14 / ..."`.
- ✅ **EVO-15 Transparent wrappers in the checker** · `v0.5` — `T` and a `transparent` wrapper of `T` (DER-18,
  `ww_si::Fixed`) are compatible, reported as the same bytes. A changed unit or prefix of a `Fixed` is breaking although
  the bytes stay (`Rule::Meaning`), a bound narrowed or widened is breaking for the side it refuses (`Rule::Bound`), and
  `Quantity` → `Fixed` is breaking with a hint that it is the intended move. Skipped definitions of `ww_si` and of any
  crate with an embedded snapshot (`ww_block::Lease` in `ww_sd`) are read from that snapshot, also at connect time. Docs
  `docs/evolution/rules.md#units-scales-and-wrappers`, `#bounds`; `wire_weaver_evolution` tests `tests::transparent`,
  `tests::ww_si_fixed`, `tests::foreign_wrapper`.
- ✅ **EVO-22 Arguments that evolve** · `v0.5` — A method or stream function evolves like a struct: a trailing argument
  with a default (`None` or empty for `Option`, `Vec`, `String`; `#[default = expr]` for any other type) is
  wire-compatible both ways, and `#[flatten]` on the only argument makes its struct the arguments, with the same bytes.
  The dynamic client, Python and `ww explain` may leave out trailing defaults, and the checker reports an added or
  promoted argument that keeps the wire as `Rule::Signature`, a Rust-only break. Docs `docs/api/arguments.md`,
  `docs/evolution/rules_api.md#arguments`; tests `tests/args_evolution`, `wire_weaver_evolution` `tests::args`,
  conformance `args.*`.
- ✅ **EVO-23 Frozen hello in link setup** · `v0.5` — Link setup opens with a hello of plain bytes at fixed positions,
  read before any evolvable layer: magic `WW`, role, one generation byte per foundation layer (framer, link,
  shrink_wrap, API model) and the setup token. A peer of another generation is refused with
  `Error::IncompatibleGeneration`, which names the layer and who should update, and a setup message the host can't read
  gives `Error::UnknownPeerFormat` with its bytes. The hello's frame is frozen per medium (USB, UDP, RTT, WebSocket) and
  read outside the framer, and the hub serves each client by its generations (`TAG_GENERATIONS`, per-layer windows in
  `crates/host/ww_hub/src/window.rs`). The RTT scan on a device (`examples_mcu/mcu_qemu` `qemu-rtt-scan` under `qemu_icount`,
  Cortex-M3, 1780 bytes of 3, 20 and 150 byte messages; instructions, not cycles) costs +4.2 instructions per received
  byte at `opt-level = "z"` (the shipping profile) and +3.7 at 3, on top of the framer's 10.2 and 8.3; about 68 (z) and
  58 (3) more per read (8 against 64 byte reads); and 21 (z) and 18 (3) per byte in a run of `0x30`.
  `nucleo-g0b1re-ww-rtt` (thumbv6m, release at `z`) grows against master 6e73b6c by 1824 B of flash (`.text` +1624,
  `.rodata` +200) and 72 B of RAM, with a stack of 136 B on the usual path and 248 B after a kept tail; `Scanner` is 33
  B. On M0 each word read is a `__aeabi_uread4` call, not counted yet. Docs `docs/advanced/link_sessions.md#the-hello`,
  `docs/advanced/hub_handover.md#version-skew`; tests `ww_link` `hello::tests`, `ww_device`
  `hello_of_other_generations`, `hello_outside_the_framer` (USB, UDP, stream), `frozen_hello_both_ways` (WebSocket),
  `wire_weaver_client` `device_with_a_framer_of_another_generation`,
  `stale_hello_and_split_tail_before_this_sessions_hello` (USB and UDP), `stream::tests::hello_outside_the_framer`,
  `unknown_peer_format`, `ww_hub` `hub_serves_by_generation`.
- ✅ **EVO-24 A wire version apart from the crate version** · `v0.5` — An API root declares a wire version apart from its
  crate version, `w2.3` for line 2, revision 3 (in `Cargo.toml` since EVO-31), and the trait gets a `*_WIRE_VERSION`
  const. `#[since = "w2.1"]` on items, fields and variants names a wire revision, which the client compares with the
  device's wire version (EVO-25) and the checker with the root's. Malformed versions and the crate-version form are
  refused with an error that says why. Docs `docs/evolution/versions.md#the-wire-version`; tests `ww_version`
  `wire::tests`, `wire_weaver_core` `wire_version_and_since`, `tests/cross_version`.
- ✅ **EVO-26 Wire versions of shared crates** · `v0.5` — Every crate whose traits or types cross the wire has a wire
  version in `Cargo.toml` (`[package.metadata.wire_weaver] wire = "w1.2"`, EVO-31), carried per crate in bundles and
  snapshots: every `ww_stdlib` crate, `ww_global` and `ww_tap` are at `w1.0`, `ww_board_info` at `w1.2`, and `ww_si` at
  `w2.0` (its 0.2.0 moved the units to `exact_units`, a wire break EVO-27's check of every snapshot pair shows).
  `#[since]` names a revision of the declaring crate, so the client refuses `ww_board_info`'s `set_reworks` (`w1.2`) on
  a device at `w1.0`, and `Error::OlderProtocol` names the crate. The checker and the connect-time check compare a
  dependency by its wire line, so a Rust-only break of a `ww_stdlib` crate doesn't break the APIs using it. Open: a
  device that resolves a global path itself still matches crate versions (EVO-29), and `exact_units` declares no wire
  version yet. Docs `docs/evolution/crate_layers.md#layer-2-ww_stdlib`; tests `wire_weaver_client`
  `since_of_a_stdlib_crate`, `stdlib_trait_found_by_wire_line`, `wire_weaver_evolution` `tests::wire_lines`.
- ✅ **EVO-27 Crate bump and wire bump from one check** · `v0.5` — `ww api check` derives both the crate bump and the
  wire bump a change needs from one snapshot comparison, and checks the declared wire version against it: a wire break
  needs a new line, a wire-compatible addition a new revision, and a Rust-only break none. A failed check prints both on
  a `needs:` line and names where the wire version is declared, a wire version that goes back or a `#[since]` newer than
  it fails, and `ww api save` refuses the same. A `ww_stdlib` crate on a new wire line is one reason, with the breaks it
  causes named under it (EVO-21). Docs `docs/evolution/checker_tool.md#when-the-check-fails`,
  `docs/evolution/versions.md#which-bump-a-change-needs`; `wire_weaver_evolution` tests `tests::both_bumps`,
  `tests::wire_lines`, `check::both_bumps_named_in_the_verdict`, `snapshot_pairs` (every saved snapshot of `ww_global`,
  `ww_tap` and the `ww_stdlib` crates against the one before it).
- 💡 **EVO-29 Global paths by wire line on the device** — A device without introspection data resolves `GlobalFull` and
  `GlobalCompact` paths itself (`ww_client_server::global_full_path`, the generated `GlobalTrait` table) by the crate
  major and minor the request carries. A host built with another crate major of a `ww_stdlib` crate on the same wire
  line therefore gets `TraitNotFound`. Done means the request carries the crate's wire line instead of the crate
  version, or next to it: a wire change of `PathKind` (`final_structure`), with an API model generation bump in the
  frozen hello.
- ✅ **EVO-25 Wire line agreed in link setup** · `v0.5` — Device and host connect a peer of the same API crate on the
  same wire line, whatever its crate version, and refuse another line: the host with
  `Error::IncompatibleDeviceProtocol`, naming both lines and who should update, the device with
  `Disconnect(IncompatibleVersion)`. A crate breaking bump that keeps the wire (EVO-22) connects, `#[since]` is checked
  against the wire version from link setup also without introspection data, and dynamic hosts and the hub keep working.
  A full client needs its root's wire version, and a compile error says how to declare it (in `Cargo.toml`, EVO-31).
  Docs `docs/evolution/versions.md#the-wire-version`; tests `tests/wire_line`, `ww_device`
  `incompatible_and_dynamic_hosts`, `wire_weaver_client` `crate_breaking_bump_on_the_same_line_connects`,
  `incompatible_host_is_refused`, conformance `device_info.wire_version`, `link_setup.wire_version`.
- ✅ **EVO-31 Wire version in Cargo.toml** · `v0.5` — Every crate, API root crates included, declares its wire version
  one way: `[package.metadata.wire_weaver] wire = "w2.3"` in `Cargo.toml`, with a bare `#[ww_api_root]`.
  `#[ww_api_root(wire = ..)]` stays for test crates (several roots on different lines, the EVO-28 bench) and is refused
  in a crate that can be published or whose `Cargo.toml` declares another one; `ww api scaffold` says where the wire
  version lives. Docs `docs/evolution/versions.md#the-wire-version`; tests `wire_weaver_core`
  `wire_version_in_cargo_toml`, `wire_version_note`, `tests/wire_line`, `tests/wire_line_old_api` (the attribute end to
  end).
- ✅ **EVO-28 A host for several wire lines** · `v0.5` — One host driver bundles a generated client per wire line of an
  API behind a facade and connects once to a device on any of them (`ClientConfig::speaks`); a line it doesn't know is
  refused, naming every line the host speaks. Scripts without generated code reach every line from introspection data:
  the dynamic client and Python write quantities exactly into each line's types, and Python has `dev.wire`. The bench is
  `tests/thermo`, three lines, each a wire break (`tests/thermo_api`'s roots `wire_v1` to `wire_v3`, simulated firmware
  `tests/thermo_devices`). Docs `docs/evolution/multi_line_host.md`; tests `tests/thermo/tests/lines.rs` (the facade),
  `dynamic.rs` (the dynamic client), `wire_weaver_py` `test_thermo_lines.py`, `wire_weaver_client`
  `host_of_two_lines_*`, `wire_weaver_core` `two_versions_of_one_crate_under_other_names`, `wire_weaver_evolution`
  `removed_variant_breaks_rust_code`. Follow-ups: EVO-32, EVO-33, CLT-61 to CLT-65, SRV-57, TOOL-34.
- ✅ **EVO-38 Snapshots per root** · `v0.5` — A crate with a `roots` table (EVO-37) has a snapshot per API root and line,
  which `ww api save` and `Check::save` save and check against the root's previous one; only the current crate version's
  files are written, so a released snapshot never changes. The crate's whole-crate files from before are read as earlier
  snapshots of the root of the same name, and a root without one is saved with a warning. Crates with one root or none,
  and `ww_stdlib`, keep whole-crate files; per-root files for `ww_snapshots` and `just save-snapshots` are EVO-46, and
  checks per root EVO-39. Docs `docs/evolution/checking_every_commit.md#a-crate-with-several-roots`; tests
  `wire_weaver_evolution` `snapshots_per_root`, `crate_snapshot_is_a_roots_previous_one`,
  `renamed_root_is_saved_with_a_warning`, `wire_weaver_core` `snapshot_per_root`.
- ✅ **EVO-41 `w0`, the design line** · `v0.5` — A crate or root on `w0.x` takes breaks without a new line. `ww api save`
  keeps a preliminary snapshot of it as on any line, and saving again replaces that version's snapshot without asking
  for a bump. `ww api check` lists differences against an earlier version's snapshot as information (also strict and
  with `require_current`), and fails only when the source no longer matches its own version's snapshot, naming `ww api
  save`. A client whose device's API hash differs compares the device's introspection data, and without it refuses
  every call with `Error::DesignLineUnchecked`; `#[since]` on w0 is a compile error, and both commands warn when such a
  crate can be published and refuse it when it has settings groups (EVO-87), since w0 is for calls only.
  `ww api scaffold` suggests `w0.0`. Docs `docs/evolution/versions.md#w0-the-design-line`;
  tests `wire_weaver_evolution` `design_line_*`, `shared_type_reached_by_a_design_line_root`, `wire_weaver_core`
  `since_refused_on_the_design_line`, `design_line_root_shares_with_a_released_one`, `wire_version_note`,
  `wire_weaver_client` `design_line_checks_the_device_or_refuses`, `any_revision_of_the_line_is_taken`.
- ✅ **EVO-39 Checks per root** · `v0.5` — `ww api check`, `ww api diff` and `Check::run` check each root of a `roots`
  table against its own latest snapshot and line. A shared type or trait that changed is named once with every root and
  line it changed on, the crate version is bumped for the root that needs the most, and a root removed from the table is
  a breaking bump that `ww api save` records in a `.removed` file. `require_current` works per root, a root on w0
  (EVO-41) needs no snapshot, and `--against` takes a root's file. All loads of one run share a
  `wire_weaver_core::CrateCache` (EVO-50): a repeated `load_crate` of `tests/thermo_api/w3` takes 80 ms instead of 198
  ms. Docs `docs/evolution/checking_every_commit.md#a-crate-with-several-roots`; tests `wire_weaver_evolution`
  `checker_per_root`, `removed_root_needs_a_breaking_bump`, `unchanged_roots_snapshot_stands_for_the_saved_version`,
  `wire_weaver_core` `crate_cache_gives_the_same_bundles`.
- ✅ **EVO-50 A shared crate cache that sees edits** · `v0.5` — `wire_weaver_core::CrateCache` keeps each load's bundle
  while every file and directory its walk read is unchanged, so a tool can hold one cache for its whole life and still
  see edits; clones share it across threads, and `Check` holds one (`Check::cache`). A repeated load of unchanged
  `tests/quantities_api` takes 0.2 ms instead of 31 ms (release); file text is not cached, since parsing is the cost (a
  cold load 211 ms, 67 ms with the source already parsed). Tests `wire_weaver_core` `crate_cache_sees_an_edit`,
  `crate_cache_is_shared_across_threads`, `wire_weaver_evolution` `a_check_sees_the_source_as_it_is_now`.
- 🚧 **EVO-53 Wire change for a codec's codes, nominal and curve** · `v0.5` — The wire change of exact_units LVL-8/LVL-9.
  `CodecDef` gains `codes` (a `CodeSpan`), `nominal` (`Option<CodeSpan>`) and `curve` (`Option<CurveDef>`, a new type:
  `id`, `referred`, `unit`, `scale`, `low`, `high`, `segments`, each `Segment` a `from` and a `CurveForm`). `CodecShape`
  drops `Power`/`PiecewisePower`/`Exp` and gains `Offset { zero: i128 }`. The user-visible side is STD-111. No device or
  host uses the format.
- ✅ **EVO-52 API loads kept across proc-macro invocations** · `v0.5` — `#[ww_trait]`, `#[ww_api_root]` and `ww_codegen!`
  keep each finished load, and the next invocation in the same rustc or rust-analyzer proc-macro server reuses it while
  no file its walk read has changed (EVO-50's stamps). On `cargo build --workspace --tests` 92 of 614 loads are reused
  (15%), and every MCU board binary 0 (one `ww_codegen!` per rustc). Incremental `--lib --tests` rebuild CPU time at
  proc-macro opt-level 0: `io_can` 7.5 → 4.4 s, `io_uart` 5.5 → 3.5 s, `streams_batched` 10 → 6.5 s, `recorder_groups`
  4.6 → 3.4 s, `thermo` and `properties` unchanged (distinct loads); several `#[ww_trait]`s of one crate (`ww_pwm`: 4
  walks of about 1 s) still each walk. Test `wire_weaver_core` `kept_until_an_edit`.
- ✅ **EVO-40 `#[moved_from]` for a resource moved across a line** · `v0.5` — `#[moved_from(w2.1, Thermo::self_test)]` on
  a resource's new place makes the checker verify that the resource is exactly the same and report one move
  (`MovedAcross`) instead of a removal and an addition. Across a break resources match by path and `moved_from` only; a
  resource added with the name of one removed elsewhere is only proposed, an own type replaced by another is named as a
  replacement, and an attribute that doesn't hold fails the wire check. A chain over several breaks keeps one attribute
  per earlier line; the attribute is read from source and is not in the `ww_self` model. Docs
  `docs/evolution/rules_api.md#moving-a-resource-across-a-line-break`, `docs/api/traits.md`; tests
  `wire_weaver_evolution` `tests::moved_from::*`, `moved_from_is_read_from_the_source`, `moved_from_of_a_new_root`,
  `moved_from_chain_over_two_breaks`, `moved_from_on_a_trait_outside_the_root_tree`, `wire_weaver_core`
  `moved_from_parses`, `tests/thermo` `checker_agrees_on_both_bumps`.
- ✅ **EVO-42 The multi-line bench in one crate** · `v0.5` — `tests/thermo_api` is one crate, `thermo_api` 4.0.0, with a
  root per line (`wire_v1` w1.2, `wire_v2` w2.1, `wire_v3` w3.0) and shared items in `common`, and its history is an
  API's development cycle: w0 at 0.1.0, the first release in 1.0.0, lines 2 and 3 in 2.0.0 and 3.0.0, and line 1 retired
  in 4.0.0 (`ww api line retire`). Its `api_snapshots/` keep every version, `tests/evolution.rs` checks each root
  against its line, and `tests/thermo_api_old` (the published 2.0.0) stands in as old firmware at w1.0 and w2.0, since a
  server can't be built at an earlier revision (SRV-58). Against EVO-28's five crates with the CLT-64 facade, the one
  crate needs 699 hand-written driver lines (764 with five crates, 1,074 before `facade!`), a generated client of 2,193
  lines (2,575), a stripped probe 112.6 KiB smaller and a checker test of 0.7 s (0.9 s), with equal rebuild times. The
  move into modules graded only compatible is EVO-54. Docs `docs/evolution/multi_line_host.md`; tests `tests/thermo`
  (one shared client for `common`, CLT-68), `tests/thermo_api` `api_evolution`, `wire_weaver_evolution`
  `same_name_in_two_modules_is_not_shared`.
- 📋 **EVO-54 Moves into another module reported as a Rust break** · `v0.5` — Moving an API into the several-roots layout
  (EVO-37) changes every Rust path (`thermo_api::Sample` becomes `thermo_api::wire_v1::Sample`), a breaking crate bump,
  but the checker asks for a compatible one ("definitions changed"). It matches a type by name when the name is unique
  in the bundle, so a type's changed path (in the model since API-46) goes unreported, and the model names a trait by
  crate and name only. The walker notes each trait's module (`SourceNotes::trait_modules`, EVO-42), but snapshots don't
  record it. Done: a changed path is reported as a move, `Rule::Signature`, Rust only, for types now and for traits once
  snapshots carry their module.
- 📋 **EVO-46 Per-root snapshots for stdlib crates** · `v0.5` — A `ww_stdlib` (or `ww_global`, `ww_tap`) crate with a
  `roots` table has no whole-crate snapshot: `load_crate` refuses it, and `just save-snapshots` saves only per-root
  files, which `ww_snapshots` leaves out (EVO-38). A device's skipped items from such a crate therefore can't be put
  back by crate version. Done: a decision on how such a crate's snapshots are found (a whole-crate snapshot of its
  shared types and traits next to the per-root files, or the per-root files keyed by crate and root), and
  `ww_snapshots::Resolver`, `Dir::files` and `ww_snapshots::build` taking it.
- 📋 **EVO-92 Compile-fail tests against a fixture manifest** — `tests/derive_compile_fail` (trybuild) covers what
  `wire_version!`, `source_bundle!` and `own_snapshot!` refuse from their arguments and from a crate with no wire
  line. trybuild generates each case's `Cargo.toml` without `[package.metadata]` and builds it with no crate source,
  so a malformed line, an unknown root or a definition that can't be put back is only tested on the expansion
  (`wire_weaver_derive` `source_bundle::tests`, `wire_version::tests`). Done: a harness that compiles a fixture crate
  with its own manifest and source and checks the compiler's message.
- ✅ **EVO-33 Clean checker findings on a new line** · `v0.5` — On a line break the checker reports what changed and no
  more: an unchanged sub-trait is not a break of its own, the label is the new crate version, and a field that changed
  scale and storage reports both. With EVO-40, a resource replaced in place or a stream item replaced by another type is
  named as a replacement, an item moved into a new sub-level and marked `#[moved_from]` as a move, and a removed item's
  namesake is only proposed. The test's loads share EVO-39's cache. Test `wire_weaver_evolution`
  `checker_agrees_on_both_bumps` on the EVO-28 bench.
- ✅ **EVO-34 Wire versions and generations in docs, CLI and Python** · `v0.5` — `ww info`, `ww report` and Python's
  `dev.info` show the device's wire version next to its crate version (`API ... (wire w2.3)`) and the hello generations
  the connection agreed on (EVO-23); the tap decoder gives a session's wire version (ww_tools). `ww list` can't show the
  wire version before connecting, since the USB string descriptor doesn't carry one; adding it is a wire-format change
  of its own. Docs `docs/cli_reference.md`, `docs/std_library/device_contract.md`; tests `tests/device_report`
  `info_of_any_device`, `ww_link` `hello::tests::generations_display`.
- ✅ **EVO-35 Unit definitions with an identity in the model** · `v0.5` — The wire change of STD-106 to the API model:
  units, scales and origins carry a `MarkerId`, `MarkerDef::Unit` holds an `exact_units::UnitDef`, and `MarkerRef` is
  gone. Bundle bytes, snapshot hashes and the conformance cases `model.marker_def.*`, `model.item_struct_extra.marker`
  and `stdlib.si.si_expr.*` change (marked `wire_change`). No device or host is listed as using the format.
- ✅ **EVO-43 Measured constants in `Magnitude`** · `v0.5` — The wire change of exact_units NUM-10: a scale's `Magnitude`
  holds μ₀ and G as exact symbols next to π, ln 2 and ln 10, and its prime list has 16 slots instead of 12. The dynamic
  client, Python's `ww.requantize` and the C runtime's tests refuse a conversion that keeps μ₀ or G without a named set
  of values. Conformance cases `stdlib.si.magnitude.*`, `stdlib.si.offset.*`, and the `SIExpr` and model marker cases
  that hold a magnitude carry the mark. No device or host uses the format.
- ✅ **EVO-44 Dimension shape and unit names in the model** · `v0.5` — The wire change of exact_units UNIT-10 and IO-9: a
  `Dim` is seven exponents in halves plus any number of distinguished bases (rad, bit, neper, counted things, a crate's
  own `base` unit), and a `UnitDef` carries its names (ASCII form, long names, aliases, UCUM code, prefixes). The walker
  reads and checks both against the compiled definitions, and Python's `dim` gives halves as floats. Conformance cases
  `stdlib.si.dim.*` and every case holding a `UnitDef` carry the mark; `dim.six_bases`, `dim.zero.rejected`,
  `dim.count.rejected` and `model.marker_def.base` are new, and `dim.root.rejected` is withdrawn. No device or host uses
  the format.
- ✅ **EVO-37 Several wire lines in one API crate** · `v0.5` — An API crate holds one `#[ww_api_root]` per line module
  (`wire_v1`, `wire_v2`) and shares types and sub-traits in a `common` module, with each root's wire version in
  `[package.metadata.wire_weaver.roots]`. `ww_codegen!(api::wire_v2::Thermo ..)` names a root by its module path, and
  `#[since = "w1.2, w2.1"]` on a shared item names a revision per line. Snapshots per root are EVO-38, and checks per
  root EVO-39. Docs `docs/evolution/multi_line_host.md#several-lines-in-one-crate`; tests `tests/multi_root`.
- ✅ **EVO-45 Quantity specs in the model** · `v0.5` — The wire change of exact_units UNIT-8: a unit names the quantity
  it measures by its marker's id (`exact_units::Resistance` for `Ohm`), quantities are `MarkerDef::Quantity`, and
  `units::Of<Q, U>` (with `Phase<A>` as its alias) is `MarkerDef::Of`. The walker checks quantities against the compiled
  list, conversions follow exact_units' rule (a height converts to a length, not to a width), the checker compares
  quantities, and the dynamic client shows `Of<Q, U>` as `U`. Conformance case `model.marker_def.unit_kind` carries the
  mark, and `model.marker_def.of`, `.quantity` and `.quantity_kind` are new; tests `tests/quantities`
  (`quantities_of_the_model`). No device or host uses the format.
  [Docs](docs/std_library/quantities_in_the_model.md#quantities-of-the-tree).
- ✅ **EVO-47 Systems of units in the model** · `v0.5` — The wire change of exact_units UNIT-9: a `Dim` names its system
  (`Si`, `Natural`, `Gaussian`) and has as many exponents as the system has bases, and systems are `MarkerDef::System`.
  The walker reads a system before a dimension's colon (`[Gaussian: g 1/2, cm -1/2, s -1]`), Python's `Quantity.system`
  names it, and the checker finds a unit moved to another system breaking; `ww_si` re-exports the systems behind its
  `systems` feature (on with `std`). Conformance cases `stdlib.si.dim.*` and every case holding a `UnitDef` carry the
  mark; `stdlib.si.dim.gaussian_half`, `.gaussian.count.rejected`, `.gaussian.ratio.rejected` and
  `model.marker_def.system` are new; tests `tests/quantities` (`systems_of_the_model`). No device or host uses the
  format. [Docs](docs/std_library/quantities_in_the_model.md#systems-of-units).
- ✅ **EVO-48 References of origins in the model** · `v0.5` — The wire change of STD-108 (exact_units PT-4):
  `OriginDef::reference` is a `ReferenceDef { id, name, how }` instead of a `MarkerId`, and
  `MarkerDef::Reference(ReferenceDef)` is appended after `System`. Conformance case `model.marker_def.origin` carries
  the mark; `model.marker_def.origin_time_scale`, `.reference` and `.reference_run_time` are new. No device or host uses
  the format.
- ✅ **EVO-49 Spare codes of a codec in the model** · `v0.5` — The wire change of exact_units' codec spare codes:
  `CodecDef` lists the codes that mean no value, and a dynamic read refuses a spare code in a `Coded`, as the typed
  `validate` does. Conformance case `model.marker_def.codec` carries the mark; `model.marker_def.codec.spare`,
  `stdlib.si.coded.mu_law_single_zero.*` (0x7F refused) and `stdlib.si.niched.mu_law.*` (0x7F the niche of
  `Niched<Coded<MuLawSingleZero>, Null<0x7F>>`) are new. No device or host uses the format.
- ✅ **EVO-55 exact_units at c132f58 on the wire** · `v0.5` — The wire change of STD-109's `CodecDef` (`codes`, `nominal`
  and `curve` appended; `CodecShape`'s `Power`/`PiecewisePower`/`Exp` gone, `Offset`/`MantissaExponent` new) and of
  `Magnitude`'s `Symbols` (`m_u`, exact_units NUM-32). Conformance cases `model.marker_def.codec`, `.codec.spare` and
  every case holding a `Magnitude` with a non-null `rest` change bytes (`stdlib.si.magnitude.*`, `.offset.*`,
  `.si_expr.*`, `model.marker_def.unit`, `.unit_conventional`, `.scale`, `.origin`, `model.item_struct_extra.marker`),
  none newly sealed. `stdlib.si.magnitude.atomic_mass_constant` and `.wide_prime` cover NUM-32, and
  `magnitude_lines_with_the_atomic_mass_constant` the walker's `m_u e`. No device or host uses the format.
- ✅ **EVO-67 A dependency changed in place** · `v0.5` — When an unpublished crate changes without a bump, a snapshot
  names its type by another signature than the source does; the checker then compares both definitions by the evolution
  rules instead of reporting a wire break. A same-bytes change of `ww_error::CommonError` is compatible in every crate
  embedding it, for plain and generic types alike, and a doc-only change already matches by shape signature (EVO-69).
  STD-111's doc change to `exact_units::IndexFrom1` is the case it covers. Docs
  `docs/nomicon/checker_dependency_changes.md#changed-without-a-version-bump-evo-67`; `wire_weaver_evolution` tests
  `tests::in_place` (`generic_doc_only_change_in_place_is_compatible`,
  `generic_breaking_change_in_place_is_breaking_at_the_field`).
- ✅ **EVO-68 Superseded definitions** · `v0.5` — EVO-67 for a dependency's trait after its snapshot was refreshed in
  place: `ww api save` keeps each own definition whose signature a refresh changes in `api_snapshots/superseded/`,
  `ww_snapshots` finds those files with the crate's snapshots (EVO-80), and the checker compares the trait resource by
  resource. Frozen snapshots that name a dependency's trait by an older signature, such as `tests/thermo_api`'s, then
  don't ask for a new wire line. Docs `docs/nomicon/checker_dependency_changes.md#superseded-definitions-evo-68`;
  `wire_weaver_evolution` tests `tests::superseded`.
- ✅ **EVO-69 Shape signature and docs signature** · `v0.5` — A definition has a shape signature, its identity without
  docs, and a signature with docs. Devices leave out and hosts put back definitions by shape, the client logs
  "documentation updated" for a device with the same API and other docs, and the checker reports a docs-only change of a
  dependency as a `note:` (an API's own docs still need the compatible bump). Frozen snapshots keep their saved bytes,
  with `ww api keep-superseded` keeping the definitions they name; the skipped references in introspection data and the
  API hashes change once, and no device or host uses the format. Docs
  `docs/nomicon/checker_signatures.md#doc-comments-of-a-dependency-evo-69`,
  `docs/nomicon/model_signatures.md#two-signatures`; tests `ww_self` `signature::tests`, `conformance` `signatures`.
- ✅ **EVO-70 Embedded definitions compared in old-format snapshots, and a pin refresh tool** · `v0.5` — Against a
  snapshot saved by an older wire_weaver (EVO-13), the checker compares the definitions two known signatures name
  (EVO-67/68) and names a break at the field. `ww api refresh-pins` rewrites a frozen snapshot's pinned references and
  dependency versions to the source's, refused on a wire break unless `--accept-breaking`; `just refresh-fixture-pins`
  runs it on the `nucleo_g0b1re_api` fixture, and `just save-snapshots` calls it, so no signature bytes are edited by
  hand. Docs `docs/nomicon/checker_older_snapshots.md#a-snapshot-saved-by-an-older-wire_weaver-evo-70`;
  `wire_weaver_evolution` tests `old_format_snapshot_passes_against_unchanged_source`,
  `compatible_stdlib_change_passes_the_fixture`, `breaking_stdlib_change_fails_the_fixture`, `tests/stdlib_evolution`
  `signatures_from_before_marker_definitions`.
- ✅ **EVO-73 Stream codec declared by the device** · `v0.5` — A wire break of `ww_client_server`: the host no longer
  offers codecs on `StreamOpen` but sets one bit, `raw`, and the device compresses a `Compressed` stream unless asked
  for `raw` and names the codec in `StreamOpened::codec`. A host that reads a codec it doesn't know (`Unknown`) opens
  the stream again with `raw`. At `fw-z` an open that takes the codec is 161 instructions shorter on a Cortex-M3 (QEMU),
  the dispatcher is 24-118 B smaller on M0+ and M3, the stack is the same, and nothing changes per event. Conformance
  cases `client_server.stream_open.*`, `client_server.stream_opened.*`; tests `ww_client_server`
  `codec_declared_and_newer`, `wire_weaver_client` `unknown_codec_reopens_raw`. No device or host uses the format.
- ✅ **EVO-71 Generations from the wire line** · `v0.5` — The four foundation crates of the frozen hello (`shrink_wrap`,
  `ww_framer`, `ww_link`, `ww_client_server`) declare their wire line in `Cargo.toml`, and their hello generation is
  read from it at compile time (`shrink_wrap::generation_from_manifest!()`), so a layer's break is bumped in one place.
  `ww_client_server` and `ww_link` are snapshot-checked, so a break there asks for `w2.0` and the generation follows;
  `shrink_wrap`'s encoding and `ww_framer`'s frames are guarded by the conformance corpus and their byte tests. The
  hello bytes are unchanged. Docs `docs/advanced/link_sessions.md#the-hello`; tests `shrink_wrap` `wire_line::tests`,
  `ww_link` `hello::tests::frozen_payload_bytes`, `stdlib_evolution` `ww_link`.
- ✅ **EVO-63 Transfer curves on the wire** · `v0.5` — STD-112's model change: `MarkerDef::Curve(CurveDef)` and
  `MarkerDef::Transfer` are appended after `Finite` (a reader from before gets `Unknown`), and exact_units' snapshot is
  saved again with `Transfer`'s marker and the curves of `Pq`, `Hlg` and `Bt709`. No sealed conformance case changes
  bytes; new cases `model.marker_def.curve`, `.transfer`, `stdlib.si.coded.pq.*`. No device or host uses the format.
- 💡 **EVO-7 Git dirty flag** — Neither `ww_version` nor codegen records git state. Uncommitted API changes are still
  caught, since they change the API's SHA signature. Firmware git info (sha, dirty, branch, tag) can be exposed through
  `ww_firmware_info`'s `bedrock_build_info` stream. Open: decide whether the link or the version also needs it.
- ✅ **EVO-17 Units compared by meaning** · `v0.5` — The checker compares units, scales and origins by their definitions
  in the model (INT-13): another spelling of the same step is compatible (`Volt, Milli` → `MilliVolt, One`, `same
  value`), and the same bytes in another scale or dimension are breaking, also at connect time, with the factor named
  (lbf·s vs N·s with STD-72's `PoundForce`: `1 on the old version is 4.448222`). A redefined own unit, a conventional
  value updated, another kind of quantity (STD-68) and a one-sided `Wrapping` are graded too. Levels and sentinels get
  their checks with STD-67 and STD-66; until then an unknown marker kind is the same only when its definition is. Docs
  `docs/evolution/units_by_meaning.md`; tests `wire_weaver_evolution` `tests::by_meaning`.
- ✅ **EVO-21 One cause for many breaks** · `v0.5` — Breaks caused by one changed dependency are grouped under it in the
  report, `N broken because <kind> <crate>::<name> changed:`, instead of reading as many unrelated breaks (`BoardInfo`,
  `Indication`, `Clock`, `Can`, `LastReset` and `Counters` after `ww_board_info`'s `Rework` changed, STD-98). Open: a
  plain field or argument changed in the checked crate's own code is not grouped, nor a same-crate redefinition the
  checker has no name for yet (EVO-17). Docs `docs/evolution/checker_tool.md#several-breaks-one-cause`;
  `wire_weaver_evolution` tests `tests::root_cause`, `tests/check.rs`
  `shared_dependency_type_is_named_once_for_every_item_it_reaches`.
- ✅ **TOOL-1 `ww` CLI** — `list` with filters, `introspect` as a resource tree (`--raw-as-sent`, `--types`) and dynamic
  shell completions (`docs/advanced/choosing_a_device.md`).
- ✅ **TOOL-2 `ww api save` / `check` / `diff`** for API bundles and snapshots.
- ✅ **TOOL-3 `ww api scaffold`** — Generates server handler stubs and the matching `ww_codegen!` call.
- ✅ **TOOL-4 Python module** — Talks to any device, with the API built from introspection, dynamic value serdes and RTT
  built in (`wire_weaver_py`, `docs/python.md`).
- ✅ **TOOL-5 Runtime literals** — Values to bytes at run time (`eval`, dynamic values).
- ✅ **TOOL-10 `ww usb-loopback` link test** · `v0.5` — Measures round trips, lost and corrupted counts and the speed in
  both directions on any device, since the link layer answers, and prints a summary table. A full-speed board
  (Portwright, 3 hubs) gives about 155 round trips/s, 375 kB/s host → device and 317 kB/s device → host with 1 KiB
  messages. Code `crates/host/wire_weaver_client/src/event_loop/core/loopback.rs`; e2e test against `ww_device::Server` in
  `device_e2e_tests.rs`.
- ✅ **TOOL-11 Dynamic observe** — Observes a level's properties from introspection alone (CLT-28):
  `DynResource::observe()` / `observe_blocking()` in Rust, `ww observe <path> [--rate MS]` printing each update's
  values, rate and link bytes/s, and `Node.observe(cfg)` in Python. It shares the typed client's subscriptions and needs
  the `sparse` flag in `ww_self` (DER-13). Code `wire_weaver_client::DynObserver`, `crates/tools/wire_weaver_cli/src/cmd/observe.rs`;
  tests `tests/observe`.
- ✅ **TOOL-12 `ww settings dump`** · `v0.5` — Decodes a `ww_settings::Store` flash dump on the host, with no device:
  pages, every item slot (valid, cut, garbage, erased) and the current record of every key, cross-checked against a real
  `Store` over the same bytes. `ww settings dump FILE --word-size --page-size [--base] [--format text|json]`;
  `ww_settings::dump::analyze` and `decode_group` for programs. Docs `docs/reference/cli/files.md#ww-settings`.
- ✅ **TOOL-18 The hub from Python and notebooks** · `v0.5.x` — The wheel serves and starts the hub (`python -m
  wire_weaver.hub`) as a Rust program does, `connect()` reaches a device through it (`hub_device`, `WW_HUB`,
  `WW_HUB_OPENS`), and `wire_weaver.hub()` talks to the hub's own API. A kernel restart reconnects well under a second
  with the device still open and steered, and two Python processes share one device. Docs `docs/advanced/hub_python.md`;
  tests `wire_weaver_py/tests/test_hub.py` with `tests/hub_pytest_device` (hub and in-process device in one binary).
- ✅ **TOOL-19 Escaped device strings in `ww` output** — `ww` shows control characters, DEL and Unicode bidi overrides in
  any device- or hub-supplied string as visible `\u{..}` escapes, so a device can't write terminal escape sequences
  through its USB strings, introspection data, `UserStr` text, pin names or hub fields. `--json` and the CLI's own
  colours are unchanged. Code `wire_weaver_cli/src/untrusted.rs`; docs
  `docs/cli_reference.md#untrusted-device-and-hub-strings`.
- ✅ **TOOL-20 `ww` over RTT** — Every device command reaches a board on a debug probe (probe-rs): `--rtt CHIP`,
  `--probe`, `--elf ELF` (no RAM scan) and `--probe-speed-khz`, also as env variables and `ww.toml` keys. `ww list
  --probes` shows who holds each probe, a busy probe names its holder, and `ww sync` and `ww dfu` go through the hub
  (key `rtt:<probe serial>:<chip>`). On a Nucleo G0B1RE (nucleo_g0b1re_template 5bcbba0) through its ST-LINK V2-1, `ww
  info` takes 0.4 s with `--elf` and 1.7 s with the RAM scan; `ww counters read` and `ww sync` reach the device and get
  `TraitNotFound` (the template serves neither), holders show as `held by ww, pid ..` and `held by probe-rs (pid ..)`,
  and `ww hub take rtt:..` and two `ww info` at once work through the hub. Docs
  `docs/advanced/other_connections.md#through-a-debug-probe`; tests `wire_weaver_cli` `device::tests`, `tests/rtt.rs`,
  the RTT byte path in `crates/host/wire_weaver_client/src/event_loop/device_e2e_tests.rs`.
- ✅ **TOOL-22 Hints for plain fields that carry a unit** — `ww api check` and `ww api scaffold` note a plain integer
  field, argument or property whose name ends in a unit suffix (`_ms`, `_hz`, `_bytes`, `_kib_s`, ...) and name the
  `exact_units::Fixed<U, P, T>` it could become; ambiguous suffixes (`_mb`) are hinted both ways and `_per_s` is not
  guessed. A small doc-comment fallback reads "in bytes", "in bits" and "in tenths of a percent" (TOOL-23 is the general
  reader). A hint is a note, printed once per crate load, that never affects the verdict or the generated code;
  `#[no_unit_hint]` silences it per item. Not covered: most of ww_can_bus's items (counted units with no shared marker
  yet, Q3; typed by hand in STD-114) and `ww_client_server`, where the walker fails first (TOOL-22b). Docs
  `docs/evolution/checker_tool.md#unit-suffix-hints`; code `wire_weaver_core::transform::unit_hint`.
- ✅ **TOOL-31 Warning for an API crate without an evolution test** — `ww api check` and `ww api save` warn when the
  crate has no `tests/evolution.rs` calling `wire_weaver_evolution::Check`, so a wire break is caught by `cargo test`
  and a pre-commit hook, not only by a `ww api check` run by hand (as STD-98's was). Like the TOOL-22 hints, the warning
  never affects the verdict. Docs `docs/evolution/checking_every_commit.md#the-evolution-test`.
- ✅ **TOOL-33 `ww api line new` / `retire`** — `new` copies `wire_vN.rs` to `wire_vN+1.rs` at `w(N+1).0` with its
  `roots` entry; `retire` retires a line once no device runs it, with the breaking crate bump (EVO-37), and keeps its
  module behind a Cargo feature unless `--delete`. Top-level single-file modules only; the bump is made in `Cargo.toml`
  unless `--no-bump`, and a workspace-inherited version is reported, not edited. Code `wire_weaver_cli`
  `cmd::api::line`; test `new_then_retire` on a copy of `tests/multi_root_api`; docs `docs/reference/cli/api.md`.
- 💡 **TOOL-34 `ww api scaffold --dep`** — The printed `ww_codegen!` call names the API by its package (`thermo_api ::`),
  which doesn't compile when the crate is a renamed dependency, as in a host bundling two versions of it (EVO-28,
  `docs/evolution/multi_line_host.md`). Done: a `--dep NAME` option writes that name instead. This is apart from
  TOOL-32. The EVO-37 one-crate layout needs no renamed dependency for a crate that holds every line, but a host of an
  API whose lines were published as versions of one crate, taken under renamed keys (the layout before EVO-42, which
  `docs/evolution/multi_line_host.md` no longer describes), still needs this option.
- ✅ **TOOL-32 `ww api scaffold --root`** · `v0.5` — `--root <Trait>` names the API root to scaffold, `module::Trait` in
  a crate with several roots (`--root wire_v2::Thermo`, EVO-37), and the printed `ww_codegen!` call and comments name
  the root by that path, so they compile there. The wire-version note of such a root points at
  `[package.metadata.wire_weaver.roots]`; `--name` is a hidden alias. Tests `wire_weaver_core::gen_server_scaffold`
  `several_roots`, `tests/multi_root_api`.
- ✅ **TOOL-35 A reason on `#[no_unit_hint]`, required under `--strict`** — `#[no_unit_hint = "reason"]` (or
  `#[no_unit_hint(arg = "reason", ..)]` per argument) says why a plain number stays plain and silences its TOOL-22 hint;
  the bare form stays accepted by default, and a reason never changes the wire or a snapshot. `ww api check --strict`,
  `ww api scaffold --strict` and `Check::assert` with `strict(true)` refuse a bare or empty reason;
  `require_current(true)` alone doesn't, so external users of the documented `tests/evolution.rs` template aren't forced
  to write one (Q37). This repository opts in (`strict(true)` in `tests/stdlib_evolution` and `tests/thermo_api`;
  `examples/blinky_api` keeps the template), and every use in it has a real reason. Docs
  `docs/evolution/checker_tool.md#unit-suffix-hints`.
- ✅ **TOOL-50 Keys of `ww list` name a device** — `--serial`, `WW_SERIAL`, `ww.toml` and a command's `DEVICE`
  argument take each key `ww list` shows; any but a `usb:` one goes through the hub. Docs
  `docs/advanced/choosing_a_device.md`; test `tests/hub_reconnect/tests/ww_keys.rs`.
- ✅ **TOOL-49 Mounted APIs in Python** — The API mounted in a slot (SRV-76) is reached by name, `dev.hub.lamp.toggle()`,
  with reads, writes, calls, streams, observers and holds. An empty slot raises `SlotEmpty`, another API in it `SlotChanged`,
  each look follows a reload,
  and `repr()` and `describe()` show what is mounted. Test `tests/python_module` `test_mounts.py`, `test_forwarded.py`. Docs
  `docs/python.md#what-is-mounted-in-a-slot`.
- ✅ **TOOL-48 `wire_weaver_py` inside another extension module** — `wire_weaver_py::register(m)` adds the classes and
  exceptions to a pyo3 module of the caller's, `device()` shows an open connection of a generated client as the dynamic
  tree, and `runtime()` is the one runtime both connect on. Quantities of two such modules calculate and compare with
  each other by number and unit (`ww_quantity::Plain`). Test `tests/python_native`. Docs `docs/python.md`.
- ✅ **TOOL-47 An API as data in Python** — `describe()` on a device, an API from source and each level gives the items
  and types as plain dicts: names, docs, effects, arguments with units and defaults, enough for a `.pyi` generator
  outside. Test `tests/python_module` `test_describe.py`. Docs `docs/python.md#using-the-api`.
- ✅ **TOOL-46 Arithmetic of `ww.Quantity`** — `+ - * /`, `abs`, comparison and `hash()` by the rules of `exact_units`,
  exact for whole numbers; `float()` only without a unit, `number` otherwise. Code `ww_quantity::arith`. Test
  `tests/python_module` `test_quantity.py`. A numpy column has the stored numbers without their unit, which `describe()` names.
- 🧪 **TOOL-27 Python to a program on a local socket** — `connect(local_socket=PATH)` reaches a program that serves its
  API on a Unix socket; a gone program raises `Disconnected` and ends iterators. Test `tests/python_module`
  `test_local_socket.py` against a server process. The named pipe on Windows has no test yet.
- 🧪 **TOOL-44 `ww list --can` without a bus** — Lists the CAN buses this PC can open, each with the name to type
  (TR-42); the shell completes the same names, and a name that opens nothing answers with them in every command. Tests
  in `tests/can_cli`. Hardware check open. [Docs](docs/reference/cli/devices.md#ww-list).
- ✅ **TOOL-42 Connecting from a device's command line** · `v0.6` — The crate `ww_connect_cli` shows a spinner, lets the
  person choose one of several matching devices with the arrow keys, and prints the time of each phase for `-v`.
  Without a terminal it fails with the devices and the flag that chooses one. Tests: `tests/connect_cli` on a pty.
- ✅ **TOOL-41 `ww call` for methods and properties** · `v0.6` — `ww call led_on`, `ww call 'set_led(true)'`, `ww call
  gain` and `ww call 'gain = 8'` call a method or read or write a property on any device from its introspection data,
  with the expressions `ww explain` reads. It prints the value returned or read (`()` for none and for a write), and a
  method's `Err` or a value outside its bounds is an error. Tested in `examples/blinky` and `examples/thermometer`.
  [Docs](docs/reference/cli/devices.md#ww-call).
- ✅ **TOOL-40 `ww_plugin`, the plugin arguments without the hub** · `v0.5` — A plugin can depend on the crate
  `ww_plugin` alone, with the device arguments, completers and plugin protocol helpers, and not link `ww_hub`
  (`tests/layers_lint` `ww_plugin_is_free_of_the_hub`). `wire_weaver_cli` re-exports them at their old paths.
- ✅ **TOOL-36 Self-registering `ww` commands** · `v0.5` — Each `ww` command registers itself with `inventory`
  (`wire_weaver_cli::registry`), and the root command, help, completion and the run loop come from the registry.
  `wire_weaver_cli` holds the generic commands, `ww_std_cli` (in ww_stdlib) the standard library's (`board`, `counters`,
  `dfu`, `pins`, `report`, parts of `info` and `sync`), and the binary `ww` (vhrdtech/ww_tools) links both. Tests
  compare the registered commands with the expected list in both crates and in the binary's help.
  [Docs](docs/reference/cli/plugins.md).
- **TOOL-39 ww-links-own-repos-commands** — Moved to vhrdtech/ww_tools (`FEATURES.md` there) with the `ww` binary and
  the wheel crate it is about: logring's and chunky_mcu_updater's commands linked into `ww` and the wheel.
- 📋 **TOOL-37 A udev rule from `ww udev`** — The command exists and is documented, but stops with an error naming this
  item. Done: it prints a udev rule for WireWeaver USB devices to pipe into `/etc/udev/rules.d/`.
- 🧪 **TOOL-16 `ww sync`** — Keeps several devices on the host's UTC at once (STD-49, crate `ww_clock_sync`), with a live
  table per device (state, source, rate, round trip, residual offset) and a line when each device and then all are
  within `--within-us`. With a ww hub running it shows the hub's steering (SRV-31) and never steers itself; `q` or
  Ctrl+C stops and says who steers the devices after. Portwright B153A, rePort B200 and B135B locked within 2 ms 1.2 s
  after a fresh start and 2.4 s after 45 s in holdover, with a phase spread of 30 µs to 1.0 ms as `ww sync` estimates it
  (±1.5-2.5 ms, with ~1.4-1.8 ms round trips); over 5 min Portwright left once on a -2.0 ms residual (±1.2 ms) and was
  back in 37 s. The phase on the pins is not measured. Docs `docs/reference/cli/sync.md`. Hardware check open:
  Portwright and rePort on one dev PC.
- 🧪 **TOOL-15 `ww pins test` / `ww pins list`** · `v0.5.x` — Pin tests on any device serving `ww_pin_diag::PinDiag`
  (STD-47) at any path, found by introspection: pulls and shorts to GND, to the supply and between points, only what
  each point's caps allow, with `release_all` at the end also on Ctrl-C and errors, and exit 1 on a fault. Points are
  chosen by names, `P<n>` ids, ranges and globs, and plan files hold `expect` (`--save` writes it), `allow` and
  `[shorts]`; names sent as ids show as `#<id>` (STD-48). Docs `docs/std_library/cli_pins.md`; library `ww_pin_probe`
  (`mock::MockBoard`), end to end in `tests/pin_diag`. Hardware check open: on rePort once it serves `PinDiag`.
- 🚧 **TOOL-6 Dev GUI / web tool** · `v0.5.x` — `wire_weaver_tool` (egui, Trunk) shows the AST and generated code, and a
  `Fixed` field's widget shows its unit and takes its slider limits from its bounds
  (`quantity::fixed_of(..).storage.bounds`, CLT-54). Open goals: a web tool like the pest playground, a dynamic UI for
  any API (MVP prototyped), widgets per type, and a mockup server UI. See `docs/dev_tool.md`.
- 💡 **TOOL-7 Generated Python wheel for a specific API** — Nothing is generated for Python: `examples/blinky_py` is a
  hand-written pyo3 wrapper around the Rust client, and `wire_weaver_py` is dynamic. The idea is typed pyo3 bindings
  generated from an API crate (see the `TODO` in `docs/api/folder_structure.md`).
- 🚧 **TOOL-17 `ww hub`** · `v0.5.x` — `ww hub serve | status | stop | who | keep` and `lend DEVICE -- CMD` (SRV-32).
  `who` names the hub, direct ww programs and, on Linux, other programs per device, with or without a hub, and `ww list`
  asks a running hub (`--direct` to enumerate USB anyway). Docs `docs/reference/cli/hub.md`,
  `docs/advanced/hub_reaching.md#the-ww-hub-command`. Open: `ww list` asks a running hub but doesn't start one.
- 🧪 **TOOL-30 `ww info` and `ww board rework allow` in the ROM bootloader** · `v0.5` — On a board in BOOTSEL or the
  STM32 bootloader, `ww info` reads the installed image's rework table and the bench record through the ROM (TOOL-29)
  and prints the verdict a reboot would reach: `runs`, `runs ... allowed for it`, or `refuses to boot: unknown rework(s)
  9 (blink code 1); flash a firmware that knows it, or ww board rework allow 9`. `ww board rework allow N...` stores an
  allowance for the installed image (the numbers must cover every unknown rework), `disallow` clears it (STD-101), and
  both take `--dry-run`. `ww dfu rp flash --follow` and `ww dfu stm32 flash --follow` tell an image that refused to boot
  from one that runs. Docs `docs/std_library/cli_board.md#ww-info-in-the-boot-rom`, `#ww-board-rework-allow-disallow`,
  `docs/std_library/ww_board_info.md#ww-info-and-ww-board-rework-allowdisallow-in-the-boot-rom`; tests `ww_report`
  `rework_check::tests` (`rom_info_text_states`, `scan_installed_image_without_a_table`), `wire_weaver_cli`
  `cmd::board::tests` (`covers_unknown_exactly_or_with_extra`). Hardware check open: a board that boots guarded (an
  unknown applied rework), `allow` then a reboot into `RunAllowed`, and `disallow` then a reboot back to `Refuse`
  (usb_io_fw PLAT-18).
- 📋 **TOOL-23 Doc-comment / sentinel / bounds hints for `ww api check`** — The general form of TOOL-22's name-suffix
  hint: read a doc comment that states a unit, scale, range or sentinel ("in µs", "0..=65535 = 0..100 %", "127 = not
  available") and suggest `Bounds` and niche forms too, not only the name suffix. TOOL-22 reads only two plain phrases
  ("in bytes", "in tenths of a percent") as a fallback when the name gives no hint; this item is the general reader
  (ranges, sentinels, more phrasings). It needs STD-64, STD-66 and INT-13 first and is to be tested on the scout's
  repos.
- 📋 **TOOL-13 `Some(None)` in Python values** — Python, and the conformance corpus, which uses its form, writes `None`
  for both `None` and `Some(None)` of an `Option<Option<T>>`. The inner `None` therefore can't be written or told apart
  when read. Done: a marker for a present `None` (such as `ww.Some(None)`). Conformance case `option.option.some_none`.
- ✅ **CLT-103 Values written back as Rust expressions with quantities** — `wire_weaver_client::expr::to_expr` writes
  a value as `parse_value` reads it: a quantity as `q!(120 Ω)`, or `q!("90 °")` where Rust can't read the symbol, an
  `Index` or `Seq` as its number; a quantity whose unit the reading doesn't know keeps its struct form.
  The quantity hooks live in `ww_quantity::expr`, without the client's transports, so a wasm app uses them too;
  `wire_weaver_client::expr` re-exports them. `ww_self::expr::to_expr_with` takes the `PrintHook`. Test: `values_as_rust_expressions_read_back` in
  `tests/quantities`.
- 🚧 **TOOL-9 Buffer visualizer / "explain" encoding** · `v0.5.x` — Traces each bit to the value it belongs to. Done: the
  dynamic decoder records every value, length, discriminant, flag and padding with its bits (`ww_self::explain`); values
  and calls are written as Rust expressions, with `ww_si` quantities (`ww_self::expr`, `wire_weaver_client::expr`,
  `q!(3300 mV)`); a whole request or event is explained envelope and payload (`wire_weaver_client::envelope`); and `ww
  explain WHAT HEX | --value EXPR | 'call(..)' [--request]` and `ww explain request|event HEX` print it. The tap decoder
  explains captured requests and replies the same way, including `Observe` grants, `PropertyUpdate`s with typed values,
  and calls through `GlobalFull` paths decoded from the host's snapshots. Open: `GlobalCompact` paths, multi requests;
  `Series` columns and sparse-struct slot headers in detail; shell completion of types and paths; a `ww call` on the
  same expressions; a GUI view (hex pane + tree, like Kaitai's Web IDE); Python `explain()` and expression input.

- The `exact_units` crate's own items (units, `Fixed`, `Magnitude`, levels, `Complex`/`Polar`/IQ, serde for the numbers,
  literals, printing, niches) are in its own `exact_units/FEATURES.md`, in six areas numbered from 1 with a `(was
  STD-xx)` note: `NUM` (number core), `UNIT` (units and markers), `PT` (points and origins), `LVL` (levels), `CPX`
  (complex quantities), `IO` (numbers and units at the edges). Its `STD → area id mapping` table gives every old
  `STD-NN` its new id. An item below that belongs to both stays here with a pointer to the new id.
- ✅ **STD-1 `ww_client_server`** — The request/event model, pruned of sideband, subscribe and rate, with variable-length
  seq numbers.
- ✅ **STD-17 `ww_timebase`** — `Clock`: device time as `ww_si::Second` (full width via `now()`), sync master / slave
  (IRIG-B, PPS), `sync_status`, a `time_map` stream mapping device time to shared time, and `set_time_of_day` for a
  master. `tests/io_timebase`, `docs/std_library/ww_timebase.md`.
- ✅ **STD-49 `ww_timebase` host sync, one UTC timescale** — Devices without a sync line follow the host's wall clock
  (UTC), and every source is ranked: a locked line (IRIG-B, PPS) > host > holdover > free. `Clock`'s optional
  `host_sync` group takes steer points from the host (crate `ww_clock_sync`), which steers at 10 Hz until the device
  reports `Locked`; a device follows one steerer at a time, with a per-device rate cache on the PC (SRV-31). Portwright,
  rePort and B135 steered by `ww sync` were `Locked` in 1.2-1.6 s, with a residual of -5..-16 µs (±55 µs) on B135 and
  within ±1.2 ms on Portwright (its 1.4-1.6 ms round trips). Docs `docs/std_library/ww_timebase.md#host-sync-std-49`;
  tests in `ww_clock_sync` (simulated device clocks) and `tests/io_timebase`; device side embedded_bedrock
  `bedrock_sync`.
- ✅ **STD-105 NaN-free floats in the model and the clients** · `v0.5` — The wire_weaver side of exact_units NUM-19: a
  float `Fixed` is never NaN unless its bound is `MaybeNan` (`ww_si::MaybeNan`). The dynamic client, Python and `ww`
  refuse NaN for any other bound before sending and on receiving, the checker sees a change to NaN-free as a bound
  narrowed, and expressions write NaN and ±∞ as `f32::NAN`, `f32::INFINITY`, `-f64::INFINITY`. Conformance cases
  `stdlib.si.fixed.f32*`, `stdlib.si.fixed.maybe_nan.*`, `model.marker_def.maybe_nan`; tests `tests/quantities`
  (`sense`, `raw_sense`), `wire_weaver_py/tests/test_offline.py`. [Docs](docs/std_library/units_in_tools.md#a-fixed-in-ww).
- ✅ **STD-106 Unit identity in the model** · `v0.5` — The wire_weaver side of exact_units UNIT-7 (piece 3): a unit's
  definition in the model is the `exact_units::UnitDef` its `unit!` compiles, with a `MarkerId` (declaring crate and
  ident), names, dimension, kind, exact scale and provenance, and scales and origins carry ids too. The walker refuses
  an `Affine` scale (°C is `origins::Celsius`), two alike-named markers of one crate and two definitions under one
  identity, and `exact_units_definitions_match_the_compiled_consts` checks every walked definition against the compiled
  one. Wire change EVO-35; the run-time side follows with STD-74.
  [Docs](docs/std_library/units_in_the_model.md#identity).
- ✅ **STD-108 Time scales in the model** · `v0.5` — The wire_weaver side of exact_units PT-4: an origin's reference
  carries its kind (exact, known only at run time, or a time scale), read from an `impl Reference` and checked against
  the compiled `Reference::DEF`. The checker explains why points of two references don't convert (a run-time zero, a
  device clock that needs a clock sync, a leap-second table between POSIX time and TAI) and finds a changed reference
  kind breaking; the dynamic client doesn't convert points between origins yet. `ww_si` re-exports the reference types.
  Wire change EVO-48; `Timed.t` on `DeviceBoot` is STD-110. Tests `tests/quantities` (`origins_of_the_model`, a crate's
  `IndexPulse`). [Docs](docs/std_library/origins_in_the_model.md#references).
- ✅ **STD-109 Non-linear codes in the model and the clients** · `v0.5` — The wire_weaver side of exact_units LVL-6: a
  codec marker (μ-law, A-law, tables, offset, mantissa-exponent) carries its definition in the model
  (`MarkerDef::Codec`, with exact_units NUM-8/LVL-10's `codes`, `nominal` and `curve`), read from source and checked
  against the compiled `Codec::DEF`. The dynamic client and Python read a code as the `Fixed` it means and write a
  quantity by its exact code, refusing a value between two codes with the nearest one named; Python's `ww.Quantity.code`
  is the code read. A `curve` and the generic `Transfer<Q, C>` are STD-112. Conformance cases `stdlib.si.coded.mu_law.*`
  (with the linear number each byte means) and `model.marker_def.codec`; tests `tests/quantities` (`coded_property`).
  [Docs](docs/std_library/coded_numbers.md).
- ✅ **STD-112 Transfer curves in the model and the clients** · `v0.5` — exact_units' `codec::Transfer<Q, C>`, a
  quantizer with a transfer curve (`Coded<Transfer<Narrow10, Pq>, NarrowSignal10, u16>`, a 10-bit PQ pixel), can be used
  in an API: the model holds the quantizer, the curve and the generic struct as three markers, and the walker reads a
  curve's `DEF` from source. The clients compute a code's light (`ww_quantity::CodedType::light`, Python's
  `ww.Quantity.light`, `light_exact`, `light_unit`); `Pq`, `Hlg` and `Bt709` are checked against their compiled
  definitions. Not yet: writing a value by its light (the signal is written), and a generic `impl<..> Codec` of another
  crate is still refused. Wire side EVO-63; conformance cases `stdlib.si.coded.pq.*` (with `light`),
  `model.marker_def.curve`, `.transfer`; tests `tests/quantities` (`transfer_curve_property`).
  [Docs](docs/std_library/transfer_curves.md).
- ✅ **STD-115 Typed numbers in `ww_client_server`** · `v0.5` — The protocol's numbers say what they are (AGENTS.md
  "Numbers are typed"): observe periods and ages are `Micros<UNib32>`, budgets `Fixed<BytePerSecond, ..>`, resource
  indices and paths `ResourceIndex`, missed sends `Count<Event, UNib32>`, capacities and bytes in flight `Bytes<..>`,
  and `HeadExt::clock_epoch` an `Index<Boot, UVlq32>`. Each is a transparent wrapper of the old storage, so the bytes
  and the dispatch cost stay the same (`just dispatch-budget`: the same instructions per request; `just flash-budget`:
  code within 4 B; a path array is cleared from a `const` zero, since `[ResourceIndex::new(UNib32(0)); N]` is a store
  loop at `opt-level = "z"`, +40 instructions a request), and `tests/stdlib_evolution` reads every change as compatible,
  with no wire line or EVO item. Left plain: stream positions and counts, `SizeHint` / `User`, `MultiIndex::Range`,
  sessions and sequence numbers; head and observe times stay `Second` until P2401#10nov-1016c. Conformance cases
  `client_server.request.absolute_path`, `.global_path`, `client_server.event.stream_data_path`,
  `client_server.multi_index.list` keep the bare `UNib32` bytes.
- 🚧 **STD-111 `CodecShape::Offset` and a curve above a codec, in the model** — The wire_weaver side of exact_units
  LVL-8/LVL-9. `CodecDef` gains `codes` (every code the `Raw` holds), `nominal` (the span a client clips or warns at)
  and `curve` (a `CurveDef` above the code, signal to light). `CodecShape` drops `Power`/`PiecewisePower`/`Exp` (never
  implemented) and gains `Offset { zero }` (video's narrow-range quantizers, affine) and a literal `Table` (`CanFdDlc`'s
  DLC table). The walker reads `Offset` and a literal `Table`, inlining a sibling `const` array where the DEF names one;
  API-62's `Transfer<Q, C>` is left out, as it has no literal without resolving its generic `Q`/`C`. Where present, it
  reads `curve: Some(CurveDef { id, referred, unit, scale, low, high, segments })` with every `Segment`'s `CurveForm`
  (`Affine`, `Power` with its `scale`, `Exp`, `RationalPower`) and `ExpBase` (`E`, `Exactly`), each parameter a
  `Fraction` literal. `exact_units::Fraction`'s body (its own `fraction!` macro, invisible to source re-parsing) is a
  named exception next to `MarkerId`'s kind of lookup. `ww_self::units::codec_def` rebuilds the borrowed `CodecDef` with
  the new fields and the `Offset`/`Table` shapes for `codec_decode`/`codec_encode`. `ww_si` re-exports the whole `codec`
  module, so `Narrow8`, `NarrowChroma8`, `Narrow10`, `NarrowChroma10`, `CanFdDlc`, `CurveDef` and kin need no new
  re-export. All five new codecs are checked against their compiled `Codec::DEF`
  (`exact_units_definitions_match_the_compiled_consts`). A `Fraction` is `±num/den · 10^exp` (exact_units NUM-33), four
  fields on the wire, canonical on decode in Rust only (SW-20); conformance cases `stdlib.si.fraction.exp`, `.negative`,
  `.third` and `.rejected` keep the walker's stand-in in step with the macro. No device or host uses the format yet.
  [Docs](docs/std_library/coded_numbers.md).
- ✅ **STD-104 `Finite` bound in the model** · `v0.5` — exact_units NUM-20's `Finite` (every finite float, neither ±∞ nor
  NaN, `ww_si::Finite`) in an API: the dynamic client, Python and `ww` refuse ±∞ before sending and on receiving, with
  their own message, and the checker sees `Unbounded` → `Finite` as a bound narrowed. Conformance cases
  `stdlib.si.fixed.finite`, `.finite.inf.rejected`, `.finite.nan.rejected`, `model.marker_def.finite`; test
  `finite_is_two_values_fewer` in the evolution tests. [Docs](docs/std_library/units_in_tools.md#a-fixed-in-ww).
- ✅ **STD-101 The rework guard** · `v0.5` — A firmware never runs a board with a rework it doesn't know: first thing in
  `main` it reads the bench record and the allowance from flash, and with an unknown applied rework and no allowance for
  this very image it blinks code 1 (embedded_bedrock `bedrock_led::code`) and reboots into the ROM bootloader. An
  allowance names the image by its build id, so it is void for every other image; only `ww` writes it, through the ROM,
  and the next flashing that needs none clears it. There is no guarded running state and no API item for it (no `GUARD`,
  allowance calls or SRV-50 gate). The guard holds from the first firmware that has it, since deployed firmware can't
  learn it. Docs `docs/std_library/ww_board_info.md#the-rework-guard`; crates `ww_board_info` (`guard`, `image`),
  `ww_rework_guard` (the boot check and the record reading, run by firmware and host), `ww_report::rework_record`,
  `ww_settings` (`mapped::MappedFlash`), `ww_firmware_info::find_build_id`, with their unit tests. The
  flashers are TOOL-29, `ww info` and `ww board rework allow` TOOL-30, and the first device usb_io_fw PLAT-18.
- 🧪 **STD-32 `ww_settings` settings store** · `v0.5` — A device's settings in its own NOR flash: `#[derive(Settings)]`
  on a plain struct, stored as a record of the fields not at their default, so firmware versions skip and keep each
  other's slots, with write-on-change, a debounce, a durable `persist` and factory reset per group, served through
  `value_on_changed` properties. Its own `Store` is power-cut safe at every word written and byte erased in any erase
  order, which `sequential-storage` 8 isn't. Docs `docs/advanced/settings_store.md` and the four chapters after it,
  `docs/evolution/rules_settings.md`; tests `crates/device/ww_settings/tests` (`just test-power-cut`). Hardware check open: real power
  cuts on a G0B1 (TEST-21), the dump decoder (TOOL-12), a demo (EX).
- 💡 **STD-33 `ww_settings` single-sector mode** — A store in one sector with a RAM copy, for a part with exactly one
  sector to spare. A power cut during its erase loses every group; the window is the whole erase, 1 to 4 s on a 128 KiB
  sector (`docs/advanced/settings_flash.md#parts-with-big-sectors`). Only if a device needs it.
- 💡 **STD-11 Register description registry** — WireWeaver for describing device registers.
- 🧪 **STD-51 Automatic sync leader election** — Boards that share a two-way link (CAN, Ethernet, USB through one host)
  choose the leader of their sync line themselves, PTP-BMCA style: the best source wins (a GPS or a host-steered board
  with a good error bound), and the lowest serial breaks a tie. Not over IRIG-B or PPS: they are one-way, so the leader
  is set explicitly with `configure_sync` (STD-49, `docs/std_library/ww_timebase.md#two-pcs-two-boards-one-line`).
  Done for CAN on CBUS-5's `TimeSync` and heartbeat: `ww_chorus::time` with `Leadership`, a hold against flapping, a
  takeover within `TAKEOVER`, `HOLDOVER` for a clock whose source went, and `SlewClock`, which doesn't jump.
  The tie-break is the 16-bit hash of the unique id, which is all a heartbeat carries. Missing: the check
  of the workspace, a run on boards (CBUS-6), Ethernet and USB.
  Tests: `ww_chorus` (`time`), `tests/chorus` (`time`). [Docs](docs/transport/can.md#who-the-leader-is).
- ✅ **STD-99 Level rates on the wire** — The wire_weaver side of `exact_units` LVL-3 (was STD-97): the walker reads
  `counted(Base)` and `ln2` / `ln10` exponents (STD-95, LVL-3 piece 1), so `exact_units`' level-rate units (`Neper`,
  `Decibel`, `Loss<L>`, `Absorbance`, `DampingRatio`, `Metres100`, ...) reach `ww_si` and every API through its
  `logarithmic` feature. Serde needs nothing more, since the text forms read the same symbol table (STD-94). Conformance
  case `stdlib.si.si_expr.decibel_loss_per_hundred_metres` (dB/100 m); exact_units' own pieces are its LVL-1..5.
- ✅ **STD-100 The walker's generic markers in step with `exact_units`' main** — The walker knows `Phase<A>` (a phase
  angle of a plane angle `A`) next to `Per`/`Times`/`Sqrt`/`Angle`, so it reads any crate snapshot that reaches it, and
  `exact_units_definitions_match_the_compiled_consts` knows the newer kinds (STD-92's `VoltAmpere`/`Var`,
  `EnergyDensity`, `DampingRatio`, `QualityFactor`, `Entropy`). The `nucleo_g0b1re_api` (now `0.4.0`) fixture signatures
  and the pinned `Clock` signature follow `exact_units::Prefix` changed without a version bump, as in the STD-59 drift.
  Found with STD-99's dependency move. Code `crates/model/wire_weaver_core/src/transform/markers.rs`, `ww_self::units::unit_in`.
- 🚧 **STD-56 `Fixed` for plain fields with a unit in their name** — `shared_us: u64`, `rate_ppb: i32`,
  `ring_capacity_bytes: u64`, `queue_len: u32` and about 80 more across `ww_stdlib`, `ww_link`, `ww_stream`,
  `ww_client_server` and the host crates. Each move keeps the bytes and is a Rust-API break per crate. A bound, a
  counted unit or a `Quantity` moved to `Fixed` needs a new wire line too, since better design wins over wire
  compatibility (tpm's `stdlib-units-survey` design note). STD-55 is built, so nothing holds it. `ww_spi` is done
  (EVO-57); the rest of `ww_stdlib` is tracked per crate under P2401 ^v0.5 +stdlib.
- 📋 **STD-77 Runtime scale parts and reference values** · `v0.5` — What device standards do at run time, without a
  refactor later. One case is a value whose exponent (decimal or binary) is a run-time field next to the compile-time
  unit and scale: the BLE GATT exponent in the format descriptor, the USB HID unit exponent, a SunSpec `*_SF`
  scale-factor register. Another is a value in % or per mille of another resource's reading ("% of a reference
  register"). Done: the model names the field or resource the scale comes from, and the dynamic client, Python and C
  apply it exactly. Exponents of 10 or 2 only: a free run-time factor (calibration, currency) is a run-time value, not a
  unit, so it belongs in `ww_si::Quantity` / `AnyQuantity` or the application (TEST-28's list).
- 📋 **STD-81 Database columns with units** — `sqlx` and `diesel` column types for `Fixed` (an integer at the fixed
  scale) and `AnyQuantity`, with the unit in the schema or in a unit column, as "Storing units" (STD-78) says. Later, as
  optional features.

## Examples (`EX`)

- ✅ **EX-1 Host examples** — `blinky` (with an evolved API), `all_gpio`, `uart`, `blinky_py` (a hand-written pyo3
  wrapper).
- ✅ **EX-2 Serialization-only examples** — `minimal_shrink_wrap`, `compare_wire_formats`.
- ✅ **EX-3 MCU examples** — nucleo_g0b1re, nucleo_h743zi2, usb_stm32h725ig, mcu_qemu and rp2 (USB, RTT, WebSocket and
  UDP over NCM).
- ✅ **EX-4 NCM UDP example** — `examples_mcu/rp2` `ww_udp_ncm`, host side `blinky_udp`.
- ✅ **EX-5 Project layout** of paired `<name>_api` / `<name>` crates (`docs/api/folder_structure.md`).
- ✅ **EX-11 Multi-property observe demo** — `motor_demo` (with `motor_demo_api`) is a VESC-like FOC controller on
  simulated time with 52 `+observe` properties in three rate tiers (25 kHz, 1 kHz, 50 Hz), observed in-process or over
  UDP; its CLI shows achieved rates and bytes per second against the budget. The code lives in the
  [motor_sim](https://github.com/vhrdtech/motor_sim) repository (its DEMO-1), where it can take GUI dependencies;
  `tests/observe` covers observe here, and EX-26 is a small copy in `examples/` for the book. Docs
  `docs/examples/motor_demo.md`.
- ✅ **EX-14 cnt counters in MCU examples** — Every probe-rs board (rp2, nucleo_g0b1re, nucleo_h743zi2, usb_stm32h725ig)
  runs through `cnt run` (`-Tcnt.x`) and counts unhandled exceptions in `DefaultHandler` (`unhandled_exceptions`);
  nucleo_g0b1re records the raw IRQ number instead (EX-27). `mcu_qemu` has no probe, so no counters.
- ✅ **EX-15 `ww_settings` demo** — `examples/settings_api` and `examples/settings` show `ww_settings` over a simulated
  flash on the real client/server code path. The `settings` bins (feature `settings`) of `examples_mcu/nucleo_g0b1re`
  (RTT, read through `EccSafeFlash`) and `examples_mcu/nucleo_h743zi2` (USB) store it in the last pages or sectors of
  bank 2. `tests/reboot.rs` checks that values survive a reboot (book chapter 1.19), and `tests/store.rs` with
  `FactorySettings` and `Device::factory_reset` serves chapters 2.27 and 2.28.
- ✅ **EX-18 Thermometer example and the simulated-device pattern** — `examples/thermometer_api`,
  `examples/thermometer_device` and `examples/thermometer` show one `no_std` server and `serve` loop over a `Board`:
  `SimBoard` on the PC, the chip's temperature sensor on a board. The API is line 1 of `tests/thermo_api`, kept equal to
  its 1.0.0 snapshot by `tests/it/same_as_thermo_bench.rs`. The `thermometer` bins of `examples_mcu/nucleo_g0b1re` and
  `examples_mcu/rp2` (USB) build in `just check` but have not run on the boards yet.
- ✅ **EX-20 Wire sizes compared** — `examples/compare_wire_formats` encodes eight typical device messages with
  WireWeaver and eight other formats (postcard, MessagePack, JSON, CBOR, wincode, protobuf, FlatBuffers, ASN.1 UPER),
  and `just book-outputs` checks the tables and `wire_sizes.svg` against `docs/generated/compare_wire_formats/`. It has
  its own `Cargo.lock`, outside the workspace, so the other formats' crates stay out of every other build. Pages
  `docs/examples/wire_sizes.md` and `docs/intro/wire_format.md`.
- ✅ **EX-19 Bench supply example and a pytest bench** — `examples/bench_supply_api` and `examples/bench_supply` are a
  two-channel bench supply with its simulated device and a hub-hosted device (`bench_supply_hub_device`, TOOL-18,
  SRV-29). `examples/bench_supply_py` is a pytest bench that drives it through the hub with no hardware (`just
  test-bench-supply-py`). They carry the book's chapters 1.16 and 1.17 (refusals, effects, labels), 2.9 and 2.10
  (flattened and default arguments, constants) and 2.15 to 2.18 (`multi_req`, claims, dumps, JSON); `tests/it/book.rs`
  writes their outputs.
- ✅ **EX-28 Packet dissector example** — `examples/dissector_api` and `examples/dissector` are a packet dissector whose
  flows and detectors a host finds by key (`FlowKey`, a borrowed `DetectorName`), for the book's chapter 2.11. It is a
  fuller version of the dissector in `tests/keyed_api`.
- ✅ **EX-21 Sensor packet example** — `examples/sensor_packet` is a weather station's sensor node and gateway on
  `shrink_wrap` alone, with no API or framework, including the next firmware's `v2`. `tests/it/book.rs` writes the
  bytes, bit layout and version table of the Basic chapters "Your data on the wire".
- ✅ **EX-25 Blinky as the book's first device** — `examples/blinky_api`, `examples/blinky_device` (its `no_std` server,
  written once over an `Led`) and `examples/blinky` (client, `blinky_sim`, `blinky_host`) are the book's first device;
  `examples/blinky_dyn_py` calls it from Python (`just test-blinky-py`). Every firmware serving the API uses
  `blinky_device`, except `no_introspect`, which shows `introspect = "disabled"`.
- ✅ **EX-26 Motor demo as a book example** — `examples/motor_demo_api` and `examples/motor_demo` are the motor_sim demo
  (EX-11) with a small motor model in place of the `motor_sim` crate. Its tests run device and host on tokio's paused
  clock and write the book's numbers into `docs/generated/motor_demo/`.
- 📋 **EX-6 Example without async** · `v0.5` — `ww_device::blocking::Server` exists, but no example uses it.
- 📋 **EX-7 Example with two media** · `v0.5`.
- 📋 **EX-8 NCM WebSocket + UDP example** · `v0.5` — Both media on one stack, sharing the backend.
- 💡 **EX-9 WebSocket over Ethernet example** for some board · `v0.5.x` — The `ws` medium already runs on `embassy-net`,
  so Ethernet needs no transport work, only an example.
- ✅ **EX-27 Crash record and reset cause on the Nucleo G0B1RE** — Every bin of `examples_mcu/nucleo_g0b1re` logs at boot
  the reset cause, the boot count and a crash saved before the reset: `HardFault` and the panic handler save a record in
  `.uninit` RAM, and `DefaultHandler` records the raw IRQ number (`nucleo_board::boot`, on embedded_bedrock's
  `bedrock_crash`). It costs about 2.2 KB of flash and 376 bytes of RAM per bin, and is checked on the board. Book
  chapter 1.7 shows the log (`docs/generated/blinky/board/nucleo_g0b1re_crash.txt`).
- 🚧 **EX-10 Reconnect demo** · `v0.5.x` — A demo that keeps reconnecting, with streams and UI feedback
  (`disconnect_keep_streams`). Done: `Commander::reconnect()` (re-selects the device with the stored config on any
  transport, restarts the loop on the kept command channel, `resume_streams()`) and `connect_keep_trying` (CLT-75).
  Missing: the UI feedback and the demo itself.
- 📋 **EX-12 Hubris-based example** with sync code · `v0.5.x`.
- 📋 **EX-13 Advanced example / project template**.
- 📋 **EX-16 Host service** — An API whose plain implementation is called in-process and served on a local socket with a
  uid policy, over TCP and over stdio, with a second API on the same listener, a result set as a stream and a trace id
  across the call. One generic call site runs against all of them.
- 📋 **EX-17 MCU examples without panic paths in flash** · `v0.5` — `examples_mcu` firmware and the TEST-30 server build
  with the toolchain setup the firmware templates get: nightly, `-Zlocation-detail=none` and trimmed paths. In
  Portwright that removes 5.5 KB of file paths and 0.6 KB of panic messages. It waits for that toolchain piece (session
  `fw-nightly-paths`, the templates). Measured with `just flash-budget` and listed per board in
  `examples_mcu/README.md`.

## Documentation (`DOC`)

- ✅ **DOC-1 Docs site** (zensical) — wire format, derive macro, showcase, API, evolution rules, transports, CLI, Python
  and std library pages.
- ✅ **DOC-7 Reading levels and a SerDes section by level** — Each page shows a Basic / Advanced / Nomicon badge from its
  front matter (`docs/intro/reading.md`, `overrides/partials/level.html`), and the SerDes nav lists the Basic pages
  first. `derive.md` and `shrink_wrap.md` are split by level, and the built-in types page matches the code. DOC-8 covers
  the other sections; DOC-16 puts the whole book in level order.
- ✅ **DOC-8 Reading levels for the rest of the site** — Home, API, Evolution, Transport, Examples and Dev tools have
  level badges and a Basic-first nav, and the standard library is grouped by family with an overview. Long pages are
  split by topic and level (`api/streams.md`, `api/traits.md`, `evolution/rules.md`, `transport/usb.md`,
  `transport/ww_framer.md`, `ww_dfu.md`, `ww_can_bus.md`, `cli.md`, `python.md`), and API and transport have entry
  pages.
- 📋 **DOC-2 Code in docs run as tests** · `v0.5` — Example tests set up from the `.md` files.
- 📋 **DOC-3 A docs page with an example for every feature** · `v0.5` — This file can serve as the index.
- 📋 **DOC-4 README pictures and showcases** · `v0.5` — including a picture showing density compared to MessagePack and
  friends; fill the `TODO`s in `README.md`.
- 📋 **DOC-5 Open docs `TODO`s** — Export of all API levels with ids (`nomicon/addressing_paths.md`), splitting traits
  into multiple files (`api/traits.md`), interrupt vs bulk (`transport/usb.md`), `T` → struct containing `T`
  (`evolution/rules.md`).
- 🚧 **DOC-6 Docs for `ww_stdlib` crates and resource doc comments** · `v0.5.x` — Done: `#[ww_trait]` leaves a Rust trait
  of the same name for rustdoc, with every resource and its doc comments (properties, streams, sinks and sub-traits as
  `ww_api::api_doc` markers, see `api/traits.md`), checked with nightly `--cfg docsrs` on a crates.io-shaped copy of
  `ww_i2c`. Missing: a docs.rs check of crates whose API uses another crate's types or traits (`ww_uart`, `ww_gpio`,
  `ww_si` types). The macro panicked on their `version = ".."` dependencies until API-14; the check is to try one on a
  crates.io-shaped copy.
- 📋 **DOC-10 Units docs section** · `v0.5` — How to choose `Fixed`, `Point`, `Level`, `Quantity` or `AnyQuantity`;
  imperial / US customary units with the ambiguity table; kinds; exactness and rounding rules; and what is out of scope
  on purpose. It links STD-78's "Storing units" page.
- ✅ **DOC-11 WireWeaver syntax highlighting in the docs** — `docs/javascripts/ww_highlight.js` colours WireWeaver tokens
  inside the <code>&#96;&#96;&#96;rust</code> blocks: `property!`/`method!`/`stream!`/`sink!` and their access modes,
  WireWeaver attributes, and exact_units' names, with no Pygments plugin and no Python at build time. ww_lsp owns the
  script, its CSS (`docs/stylesheets/ww_highlight.css`) and the token lists (`docs/javascripts/ww_tokens.json`); this
  site vendors copies, and `tests/docs_highlight` fails when they differ from the ww_lsp `Cargo.lock` pins. Colours
  reuse the theme's `--md-code-hl-*-color` variables for both palettes.
- ✅ **DOC-12 Tapes and logring in books of their own** — The ww_tape and logring books build in their own repositories;
  `docs/tapes.md` and `docs/logring.md` say what each is and link there, and no book includes another. The
  Reference links each repository's feature tracker on GitHub (`docs/reference/feature_trackers.md`).
- ✅ **DOC-13 The book on the `vhrd_zensical` kit** — The book builds on the `vhrd_zensical` kit, pinned once in the
  justfile: its build stamp, `vz-console`/`vz-rust` lexers, `vz-code.css` and `vhrd_zensical.code_refs` for the main
  crates. `just serve-docs` and `just build-docs` run `vz serve` / `vz build --name wire_weaver` after `book-assemble`;
  `just build-docs-strict` adds `-- --strict`. The glossary and abbreviations files are DOC-16's.
- ✅ **DOC-16 The book in level order** — The nav has four parts, Introduction, Basic, Advanced and Nomicon, each holding
  pages of one level and opening with a landing page; the Reference (with links to the five feature trackers on GitHub)
  and Articles follow outside that order. `just book-check` (the kit's `vz check`, also in `just test`) fails a step
  down, a page in the wrong part, without a level or listed twice, a bare `rust` fence outside the waivers in
  `book_checks.toml`, and a file under `docs/generated/` that no page includes. Terms live in `docs/glossary.toml` and
  abbreviations in `docs/abbreviations.toml`; the `book_outputs` crate checks a test's output against `docs/generated/`,
  and `just book-outputs` writes them. Notes for writers: `docs/reference/for_writers.md`.
- ✅ **DOC-18 Coloured `ww` transcripts and file cards in the book** — A `ww` fence colours a transcript of the `ww`
  tool, API trees included (`docs_ext/ww_docs_ext/ww_lexer.py`, a Pygments lexer registered in `pyproject.toml`). Every
  file a rewritten page names is a file link with a card (`vhrd_zensical.code_refs`, REFS-1), and `code_refs` indexes
  the thermometer's crates beside the framework's. `docs/intro/reading.md` and `docs/reference/for_writers.md` explain
  both; chapter 1.12 uses both.
- ✅ **DOC-20 Units in depth chapters and `@book/` includes** — The Advanced "Units in depth" part (ww_base's pages for
  `ww_si`, `ww_numeric`, `ww_date_time`, `ww_version`) runs on compiled examples, with bytes and outputs from `book_*`
  tests of ww_base and from `tests/quantities` and `tests/customary`. In a page copied by `ww_book`, `--8<--
  "@book/path:section"` includes a file of this repository.
- ✅ **DOC-22 Comparison pages** — The book's Comparisons section sets WireWeaver beside Binder, Protocol Buffers,
  gRPC, Cap'n Proto, FlatBuffers, postcard-rpc, eRPC, MAVLink, Bluetooth GATT, Zenoh, ASN.1, CCSDS with PUS, and F
  Prime: one page each, with a side-by-side table, the differences that matter when choosing, and the other project's
  sources (`docs/compare/`). A second table per page compares types, instances, keys, run-time attachment, API
  identity, shared interfaces and errors. Two more per page compare calls over time (timeouts, cancel, flow control,
  large data, several items in one request) and metadata, languages, tools and maturity; `at_a_glance.md` holds
  all frameworks in two tables, and `framing.md` compares packing, splitting, time windows and priority.
- ✅ **DOC-24 Typed common-error details in the book** — [Errors in depth](docs/api/errors.md#typed-details) shows a
  device's detail type (API-80) from compiled includes of `tests/common_detail{,_api}`, its glossary term "detail
  type", and the cost against a text detail from `just detail-budget` (flash and stack on Cortex-M0+, instructions on
  M3 under QEMU, `docs/generated/measured/detail.txt`). A typed detail takes 96 to 144 B more flash than a text
  one, and the same stack.
- ✅ **DOC-25 Two new bare fences left uncounted** — CLT-101 and CLT-102 added a `rust` fence each to
  `api/methods.md` and `advanced/in_process.md` without updating `book_checks.toml`. Fixed by including compiled,
  checked sources instead: `tests/methods`'s `promise_answer_wakes` test for `call_promise`/`ready()`, and a new
  `door_lock_api`/`door_lock` `DoorLockPromises` (its own `promise_client`, CLT-102) with a test exercising it
  (P2401#20dec-0205).
- 🚧 **DOC-21 Book figures in the page's scheme** — Every figure is an SVG inlined into its page in a `<figure
  class="vz-figure">` with a caption, drawn in the classes of the kit's `vz-figures.css` (accent: the brand red,
  `docs/stylesheets/vhrd.css`), so it follows the light and dark scheme. Hand-drawn figures live in `docs/figures/`
  (logos stay in `docs/assets/`); generated ones are drawn by `book_outputs::svg::Svg`. The kit's `vz check` fails a
  figure shown as an image, with a colour or font, or without a label. `[figure_waivers]` in `book_checks.toml` lists
  the hand-drawn figures not redrawn yet and only shrinks. Done: the call path, the four generated figures, and the
  figures of the sensor, instrument and API-change chapters. Open: the remaining hand-drawn figures.
- 📋 **DOC-23 Figures on the comparison pages** — Each page of `docs/compare/` explains in prose how the other format
  or framework differs and has no figure. Done looks like a generated figure per page where bytes differ, such as one
  message from `examples/compare_wire_formats` laid out in both formats, drawn by `book_outputs::svg::Svg` from a real
  run.
- 🚧 **DOC-17 Book chapters built on the examples** — Each chapter runs on one example device, shows code only as
  includes of marked sections of compiled sources, and shows output (a `ww` transcript, a Python run) written by a
  golden test into `docs/generated/`. Missing: the other chapters of the outline. Done:

    - Introduction 0.1 to 0.5 (`docs/index.md`, `docs/intro/what_it_does.md`, `first_look.md`, `wire_format.md`,
      `reading.md`): three hand-drawn figures, blinky's transcripts and the generated wire-size chart. The notes for
      writers are `docs/reference/for_writers.md`.
    - Basic 1.1 to 1.4, "Your data on the wire" (`docs/basic/types_on_the_wire.md`, `borrowed_and_owned.md`,
      `built_in_types.md`, `structs_and_enums.md`, `types_that_change.md`), on the sensor packet (EX-21): a generated
      `bits` layout and `docs/assets/borrowed_owned.svg`, `old_new_reader.svg`. `types.md` and shrink_wrap's `derive.md`
      keep their Advanced halves.
    - Basic 1.5 to 1.9, a first device (`docs/basic/first_device.md`, `methods.md`, `board.md`, `command_line.md`,
      `python.md`), on blinky (EX-25): five figures, `ww` transcripts and the host program's output of the simulated
      device, transcripts of a Nucleo G0B1RE (`docs/generated/blinky/board/`, recorded on the board, kept by `just
      book-outputs`), and `examples/blinky_dyn_py` (`just test-blinky-py`).
    - Basic 1.10 to 1.15, on the thermometer: 1.10 Numbers that know their unit (`docs/basic/units.md`), 1.11
      Temperatures and timestamps (`temperatures.md`), 1.12 Properties (`properties.md`), 1.13 Watching a value
      (`observing.md`), 1.14 Streams and sinks (`streams.md`) and 1.15 Channels (`channels.md`). Hand-drawn figures are
      in `docs/assets/`; figures and `bits` fences are generated by `examples/thermometer/tests/it/book.rs`; Python
      scripts are in `examples/thermometer_py` (`just test-thermometer-py`).
    - Basic 1.16 to 1.19, an instrument (`docs/basic/errors.md`, `effects.md`, `test_bench.md`, `settings.md`), on the
      bench supply (EX-19) and the settings example (EX-15): four hand-drawn figures and outputs from
      `examples/bench_supply/tests/it/book.rs`, `examples/bench_supply_py` (its scripts and its pytest bench's outcomes)
      and `settings_reboot`. `api/errors.md`, `api/metadata.md` and `advanced/settings_store.md` are the Advanced
      halves.
    - Basic 1.20 to 1.26, Getting connected (`docs/basic/transports.md`, `usb.md`, `udp.md`, `websocket.md`, `rtt.md`,
      `byte_streams.md`, `connection_loss.md`): six hand-drawn figures, and a figure and transcripts from
      `examples/thermometer/tests/it/connected.rs`, `thermometer_connect`, `thermometer_keep_trying` and
      `thermometer_sim --udp`. The transport pages of `docs/transport/` are the Advanced halves.
    - Basic 1.27 to 1.29, the standard library, live in ww_stdlib's `docs/` (`using.md`, `gpio_expander.md`,
      `uart_bridge.md`, `device_info.md`) on its EX-22 to EX-24 examples.
    - Basic 1.30 Changing your API (`docs/basic/changing_your_api.md`) on `blinky_evolved`, with
      `docs/assets/versions_matrix.svg`; 1.31 Your own project (`your_own_project.md`) on the thermometer's crates, with
      `docs/assets/project_crates.svg` and `ww api scaffold`'s code; 1.32 Python in full (`python_in_full.md`) on
      `examples/thermometer_py`'s scripts.
    - Advanced 2.20 to 2.23, observing and batching (`docs/advanced/observe_levels.md`, `observe_budget.md`,
      `observe_device.md`, `observe_arrays.md`, `every_sample.md`, `observe_cells.md`, `batched_streams.md`,
      `batching_inside.md`, `totals.md`), and 2.26, the motor controller (`docs/examples/motor_demo.md`), on the motor
      demo (EX-26), with `observe_tiers.svg` and `batched.svg` drawn by `examples/motor_demo/tests/it/book_tiers.rs` and
      `book_samples.rs`. They replace `api/observing.md`, `api/batching.md` and `api/totals.md`.
    - Advanced 2.27 and 2.28, the settings store and ECC-safe flash, replace `api/settings.md` and `api/ecc_flash.md`.
    - Nomicon 3.2 to 3.8, inside shrink_wrap and code size: shrink_wrap's `wire_format.md` is split into internals and
      encodings, and `code_size.md` into the bench, where the bytes went, hot paths and build settings, and what is
      left, each a Nomicon page; `serdes/conformance.md` is kept.
    - Nomicon 3.21, Series: the bits and the cycles (`docs/nomicon/series_bits_and_cycles.md`): the encoder speedup,
      shared clock, observe cells and SW-68 bit writer material from `articles/series.md` not already covered by
      `wire_format_encodings.md` or shrink_wrap's `series_cost.md`.
    - Reference R.1 to R.8: the derive reference, a command page per group with help text written by golden tests
      (`wire_weaver_cli`, ww_stdlib's `ww_std_cli`), the conformance matrix, the standard library's crate pages with
      reference pages for `ww_counters`, `ww_dfu` and `ww_recorder`, the examples pages generated from
      `docs/examples/catalogue.toml` and checked by `tests/book_examples`, the glossary, `for_writers.md` with the
      writing style, and `feature_trackers.md`.
    - Articles: `articles/series.md` is an essay that links the chapters; its measurements with no other page are in
      `nomicon/series_bits_and_cycles.md`.

## Testing, CI and performance (`TEST`)

- ✅ **TEST-1 CI on GitHub Actions** — fmt, sort, typos, clippy, rustdoc, nextest, doctests, semver-checks and MCU builds
  (`.github/workflows/ci.yml`).
- ✅ **TEST-2 Integration tests** — One crate per API feature, run against the real host event loop over `in_process`
  (`tests/`).
- ✅ **TEST-3 Device-side end-to-end tests** — Real framers run on both ends.
- ✅ **TEST-4 Timeout tests** — Methods, properties and streams, in the async, blocking and promise forms.
- ✅ **TEST-5 Method tests** — Calls, unimplemented methods, deferred replies and deferred methods never answered.
- ✅ **TEST-6 Property tests** — Multi-req and single-req servers, user errors.
- ✅ **TEST-7 Stream tests** — Byte buffers, basic and user types, open and close, sideband both ways, sinks, arrays of
  streams.
- ✅ **TEST-8 Framer fuzzing** — A fuzz target for the framer (`fuzz/`).
- ✅ **TEST-23 Wire-format conformance matrix** — One corpus of cases (`tests/conformance/corpus.json`) keeps every
  consumer of the wire format byte-identical: the Rust derive, the `ww_self` dynamic client, Python and C. A case that a
  consumer can't express carries a gap mark naming the item that fixes it, and the matrix runs in `just test` and CI. It
  replaces an IR for the two layout engines (API-25 dropped). The gaps it found are INT-9, INT-10, TOOL-13 and SW-66.
  See `docs/serdes/conformance.md` and `docs/serdes/conformance_matrix.md`.
- ✅ **TEST-24 Frozen golden bytes guard** — A case's golden bytes can't change, and the case can't disappear, once it is
  in the corpus at the merge base with main. A deliberate wire break marks the case with `"wire_change": "EVO-n /
  reason"`, with that `EVO-n` item and a breaking CHANGELOG entry. CI's `test` and `coverage` jobs fetch the full
  history so that the guard runs there. `tests/conformance/src/frozen.rs`, `tests/matrix.rs::frozen_bytes`; see
  `docs/serdes/conformance.md`.
- ✅ **TEST-25 Coverage guard** — Every `ww_self::Type` variant and every wire-relevant `shrink_wrap_derive` directive
  has a conformance case or a listed gap; a new variant fails to compile until it is handled. Its gaps are INT-11 and
  SW-67. `tests/conformance/src/coverage.rs`, `tests/matrix.rs::coverage`; see `docs/serdes/conformance.md`.
- ✅ **TEST-45 Wasm module check works across hosts** — `wasm32-unknown-unknown`'s LLVM backend orders and inlines
  functions differently by host even from the identical rustc commit and LLVM version, so the committed
  `examples_mcu/usb_stm32h725ig/modules/*.wasm` are built and compared byte for byte only on
  `x86_64-unknown-linux-gnu` (CI's host); `just wasm-modules` refuses elsewhere. `just check-wasm-modules` there
  instead runs `ww-wasm-compare`, which checks only the imports, exports, data segments and `ww_model` section that
  don't depend on it. `crates/device/ww_wasm/src/bin/ww-wasm-compare.rs`; see
  `docs/advanced/wasm_slot.md#building-the-module-images-on-different-hosts`.
- ✅ **TEST-46 `ww_chorus` checks its API on every commit** — `ww_chorus` had no `tests/evolution.rs` calling
  `wire_weaver_evolution::Check`, so a wire break in it was caught only by running `ww api check` by hand.
  `crates/protocol/ww_chorus/tests/it/evolution.rs`; see `docs/evolution/checking_every_commit.md`.
- ✅ **TEST-47 Generated std client's own items get a doc** — `new`, `config` and a level accessor had no doc
  comment, and `disconnect`'s was garbled, so `#![deny(missing_docs)]` failed in a consuming crate.
  `crates/model/wire_weaver_core/src/codegen/api_client.rs`; `tests/client_docs`.
- ✅ **TEST-44 Evolution checker tests resolve without scanning `CARGO_HOME`** — `find_cargo_dirs` ran the unlocked
  scan of the whole of `CARGO_HOME` even after the workspace lock already found the crate at another version, and
  the evolution checker's own tests ran it for scratch crates no lock will ever pin. The scan now runs only when the
  lock found nothing at all, and these tests resolve through a lock-only resolver. `stdlib_evolution::ww_si` went
  from 3.9 s to 0.05 s alone; it and seven `wire_weaver_evolution`/`wire_weaver_client` tests pass
  `--stress-count 13` in under a second total. `crates/model/ww_snapshots/src/resolver.rs::find_cargo_dirs`,
  `ww_snapshots::resolver::tests::a_crate_pinned_at_another_version_skips_the_unlocked_scan`.
- ✅ **TEST-37 The borrowed writer and shape cases in the conformance matrix** · `v0.5` — The matrix reads and writes
  every case with the borrowed type too, so bugs of the borrowed derive such as SW-81 (EVO-81) fail it. 90 generated
  shape cases cover every list and string field kind: empty, with one and with many elements, aligned and mid-byte, last
  and followed by a bool. With SW-81 reverted, `shape.bytes.mid_last.empty` and `shape.bytes.mid_bool.empty` fail.
  `tests/conformance/src/borrowed.rs`, `tests/conformance/src/shapes.rs`; see [shape
  cases](docs/serdes/conformance.md#shape-cases).
- ✅ **TEST-48 `ww` closes a CAN bus, end to end** — `tests/can_cli` runs a `ww` binary with a `loop` interface
  registered, the joint board behind it. `info`, `call`, `introspect` and `list --roll-call` reach the board, and the
  interface records its close. A stopped `ww` (SIGINT) still closes it and exits 130. The test found a bus dropped
  unclosed by `ww info`: a dropped bus now closes itself, and `can::close_all` awaits that.
- 📋 **TEST-49 Conformance of the protocol's messages through the model** — `Request`, `Event`, `Error` and the link's
  messages aren't types of an API in the model, so only the Rust derive checks their cases; the dynamic client, the
  explainer, Python and C skip them with a gap. Done: a model of `ww_client_server` and `ww_link` feeds those consumers,
  and the gaps that name this item are gone.
- 📋 **TEST-43 Fuzz smoke runs for every target** — Only `framer-keyed` and `uart-line` replay in
  `just test` (`test-fuzz-smoke`). `framer-tx-rx`, `framer-lossy`, `link-hello`, `introspection`, `series-dynamic` and
  `batch-seal` have no smoke run and no seeds in git, and the last three build only under `cargo fuzz` (`cfg(fuzzing)`
  modules). Done means each body in the `fuzz` library or its crate, replayed from committed seeds on stable.
- 🐛 **TEST-42 Release leaves API snapshots unsaved** — `perch release` 0.10.2 left `ww_link` without an
  `api_snapshots/ww_link_0_10_2.ron`, so `stdlib_evolution::ww_link` broke on `next` right after the release. The
  release runs `just release-files` "where the repo has that recipe"; this repo's justfile has none, so nothing ran
  `just save-snapshots` for the new version. Fix: add a `release-files` recipe (P2401#20dec-0150).
- 🐛 **TEST-41 Hub tests fail calls under load** — `tests/hub_reconnect` `live_handover.rs`
  `a_holder_hands_its_live_link_to_the_hub` failed 2 of 3 runs at load average 18: the hub took 1.1-3.1 s to
  start, and meanwhile 11-16 of the holder's `add` calls ended in `Err(Timeout)`, before the handover itself (21
  requests in flight, done in 29-40 ms). `the_hub_dying_in_the_commit_leaves_the_holder_going_on` and
  `answers_waiting_in_the_device_reach_the_holder` failed the same way in a parallel run; all pass 8/8 at load 14.
  At load 35, `device_move.rs` `an_app_moves_its_device_to_the_hub_by_release_and_reopen` and
  `an_app_cant_move_a_device_back_that_another_program_uses` failed as well. An `emit` call and a stream resume
  through a hub started 0.1 s before ran past the 1 s default request timeout.
  Fixed for `live_handover.rs`: the device holds a request until the handover is done (`TestDevice::hold_requests`),
  and the holder's calls time out after 10 s. `device_move.rs` still depends on the wall clock.
  Done means finding what stalls the holder's calls while the hub starts, and
  the tests passing under `--stress-count` with the CPU loaded.
- 📋 **TEST-38 Shape cases of a `Series`** — A `Series<T>` field is written as columns with their own layout, so the
  shape table of TEST-37 doesn't cover it. It carries a gap in `FIELD_KIND_GAPS`. Done means shape cases of its own:
  empty, one and many items; aligned and mid-byte; last and followed by a bool.
- ✅ **TEST-26 Credit sink resume on hardware** · `v0.5` — Portwright's header UART tx credit sink (API-34) resumes on
  hardware without losing or repeating a byte. The test (`portwright-core/examples/uart_resume` in portwright, USART5 at
  921 600 Bd, jumper IO7-IO8) sends 1 MB of numbered lines. In every run each byte arrives on the line exactly once and
  in order (0 mismatches). The runs also hit a lost wrapped write in the firmware's pipes.
    - A plain run takes 14.3 s (70 kB/s).
    - With 4 link drops (`disconnect().keep_streams()`, 200 ms down) the run takes 15.3 s. `Commander::reconnect()`
      takes 10-22 ms including the resume, and the first flush after it 0 ms.
    - A restarted host process continues from the saved cursor: the resume takes 2.6 ms, and the device was 544 B past
      the cursor.
- 📋 **TEST-28 Units coverage against the standards** · `v0.5` — A dev-only test (not shipped) walks the public unit
  lists of UCUM, UNECE Rec 20, BLE GATT units, USB HID, the BACnet engineering-units enum and IODD as facts. It shows
  each unit representable exactly in `exact_units`, or lists it on a short written "cannot, because" list for review. A
  capability enters `exact_units` only as a pattern that a class of units or a standard's structure uses, never for one
  odd value. Non-linear or empirical scales (AWG, Beaufort, Richter, Rockwell, octane, API gravity, shoe sizes),
  ill-defined codes (GATT "decibel" without a reference, month / year durations, unqualified kcal) and data-defined
  scales go on the list, at most as named functions or "unknown, reported". A free runtime factor (calibration,
  currency) is listed as "runtime value, not a unit", carried by `ww_si::Quantity` / `AnyQuantity` or the application.
- 📋 **TEST-29 Units zero-cost gate** · `v0.5` — The ELF comparison of TEST-27 (`just units-elf`) is not a gate yet. Done
  means `just test` and CI fail, with the per-symbol diff, when a plain / unit-typed pair (range check, struct encode
  and decode, `Series` encode and decode) compiles to different code on any core and firmware profile measured (M0, M4F,
  M33; `opt-level` `z` and `3`). A `Quantity` with a named prefix that grows in RAM fails too.
- ✅ **TEST-27 Units firmware budget** · `v0.5` — `just units-budget` measures what `ww_si::Fixed` costs on an MCU
  against the plain fields it replaces, at the profiles firmware ships with, and `just units-elf` compares the code
  instruction by instruction. `Fixed` costs no instructions, cycles or stack, and 44 B of flash at `fw-z`. STD-63's
  rounding conversions were measured against hand-written ones on M0 and M4F at `z` and `3` (the exact_units book's
  [Cost on Cortex-M](https://exact.vhrd.tech/fixed_point/cost/)). STD-72 needs no measurement of its own: its markers
  are zero-size types, and `Fixed::convert` is `Fixed::to`'s compile-time factor. See `docs/articles/units_budget.md`
  and `docs/nomicon/fixed_proof.md`.
- ✅ **TEST-36 Layer lint** — `/layers.toml` gives every crate of every workspace in the repository a layer and says
  which layers each layer may take; spirit_level's map lints read it too. `tests/layers_lint` fails on a crate missing
  from the map, on a dependency edge its layer doesn't allow, and on an API crate (`[api] crates`, R1 / API-68) that
  pulls the runtime into a build. An allowed edge names the refactor (`R1`..`R10`) that removes it and fails once the
  edge is gone, so the allow-list only shrinks. Layer 7 (vhrdtech/ww_tools) is not checked here. See
  `tests/layers_lint/README.md`.
- 🚧 **TEST-9 Remaining test coverage** · `v0.5` — Coverage still missing, ticked off as it lands:
    - [ ] properties: unimplemented, observe stream
    - [ ] streams: promise timeout
    - [ ] methods: return type evolving to a struct
    - [x] methods: adding arguments (EVO-22, `tests/args_evolution`)
- 🚧 **TEST-10 Binary size tracking** · `v0.5` — Done means CI tracks flash and RAM per feature for a set of examples.
  Compile-time construction, so that only the final bytes remain, is worth considering.
- 📋 **TEST-11 Test coverage kept up** — Coverage was around 70 % on average on 1 Oct 2026, with the important crates at
  80-90 % and `ww_framer` at 97 %. It must not drop: new features and fixes come with tests, and the crates that are
  behind get raised.
- 📋 **TEST-12 Coverage with hardware in the loop** · `v0.5.x`.
- 📋 **TEST-13 TODOs round** · `v0.5.x` — A pass through the `TODO` comments in the source.
- 📋 **TEST-14 Update of all dependencies** · `v0.5.x`.
- 📋 **TEST-15 Serialization speed on MCU and host** — Nothing measures it yet. Done means numbers for LE vs BE, array
  access vs pointers and the `UNib32` implementations.
- 🚧 **TEST-19 Lossy test medium** · `v0.5` — An in-process medium drops, duplicates, reorders, stalls and disconnects on
  a seeded schedule, with the stream reliability scenarios S1-S6 as end-to-end tests (`docs/nomicon/stream_loss.md`).
  Done: `tests_common::start_device_async_udp` serves a test server on the simulated UDP of TR-21, and every host
  datagram goes through an `Impair` (`Fate::Deliver`, `Drop`, `Delay(n)`); `tests/totals` uses it. Missing: duplicates,
  stalls, the device-to-host direction and S1-S6.
- 🚧 **TEST-21 Power cuts against a flash store on STM32** — `examples_mcu/ecc_flash_g0b1` runs a sequential-storage map
  on `ww_ecc_flash` (SRV-19) in bank 2 of a G0B1:
    - [x] Reset loop: every boot loads all keys and checks them against what earlier boots committed, then a SysTick
      reset at a random time cuts the stores. 3000 boots on the B153A (J-Link) gave 655 stores, resets during 28
      programs, 453 erases and 1537 reads; every committed value loaded, and none was corrupted. No word fails its ECC
      check because on G0 a system reset waits for the flash operation (`src/bin/reset_cut.rs`). The 73 page erases cut
      1-20 ms into their ~22 ms all left the page fully erased, and programs stop only between double words.
    - [ ] Real power cut against `ww_settings::Store` on `EccSafeFlash`, so that the zeros path of SRV-19 runs on
      hardware. The B129A is powered through the Portwright plug VBUS switch (U601, AOZ1375), switched from the PC in a
      loop with Portwright's `plug.vbus_mode` (portwright API-11, in progress). The device can't keep its counters
      across a power cut. A host program reads the loaded and committed sequence numbers and the ECC count over SWD
      (Portwright CMSIS-DAP), ending the session before each cut so that SBU/CC don't back-feed the board. It checks
      that every boot loads at least what was committed before the cut.
- 💡 **TEST-16 Host queue on a slow VM** — Open question: does it lead to fewer or no missed packets?
- ✅ **TEST-30 Flash budget of a server** · `v0.5` — `just flash-budget` measures the flash of a server's floor and of
  one more resource of each kind; every flash-diet piece (SRV-51..54, SW-69..73, SRV-62's `keyed!`) reports its before
  and after with it. `just dispatch-budget` adds the instructions per request on a Cortex-M3 under QEMU. See
  `docs/articles/flash_budget.md` and `docs/nomicon/flash_harness.md`.
- ✅ **TEST-31 Golden reply bytes of the dispatcher** — Recorded replies to one request of every resource kind guard
  SRV-51, SRV-52 and SRV-53. A sync and an `async` server must agree, and a sealed reply can't change (the rules of
  TEST-24); `just dispatch-golden-update` fills in a new case. Codegen never raises
  `ErrorKind::ReadPropertyWithSeqZero`: seq 0 suppresses the reply for a `Read` too, as for any request kind. A path
  element past a leaf method's own path is unused, not `BadPath`. See `tests/dispatch_golden/README.md`.
- ✅ **TEST-32 Flash attribution by inlined frames** · `v0.5` — `just flash-attribute ELF` splits a firmware's flash by
  inlined frames when TEST-30's totals move: by crate, by generated dispatcher function, by function and by serdes impl
  with its copies. `--gen` (a `ww_codegen!` `debug_to_file` dump) names the type of each resource arm, and `--sites
  PATTERN` lists the call sites of matching functions (SW-74). The ELF needs debug info.
  `examples_mcu/fw_budget/src/attribute.rs`; see `docs/nomicon/flash_harness.md`.
- ✅ **TEST-33 No-float firmware guard** · `v0.5` — `just no-float-guard`, part of `just test`, fails on any forbidden
  symbol (`--guard-strict` is the default). The rule (D2) is no floats on a device unless a type is a float or a feature
  turns them on. A fixture (`examples_mcu/mcu_qemu/src/bin/no_f64_guard.rs`, `qemu-no-f64-guard`) calls every
  device-relevant `ww_si::Quantity` operation (`to_in`, `rescaled`, `PartialOrd`, a bounded decode, `to_fixed`, `Timed`,
  `steps`). `examples_mcu/fw_budget/src/no_f64_guard.rs` builds it, also from `just flash-budget` (`fw_budget --flash`),
  on `thumbv6m-none-eabi` and `thumbv7em-none-eabihf`, at `fw-z` and `fw-3`, in the two groups below. Both groups fail
  on 128-bit helpers and on the slow paths found by name (`to_ratio`, `rescale_slow`, `sqrt_f64` and the rest in
  `no_f64_guard.rs`), which catch math that left no helper symbol. A path inlined into its caller, with no symbol, stays
  unseen. Each build prints its symbols and bytes, and bytes per crate.
    - No floats (`u32`, `u32+u64`, `--no-default-features`): any f32 or f64 helper fails. On `thumbv7em-none-eabihf`,
      which has an FPU and so no helpers, any VFP `.f32`/`.f64` instruction in the `llvm-objdump` disassembly fails.
    - Opted in (`u32+f32`, `u32+u64+f32`, `--features guard-u64` for the 64-bit `Integer` of usb_io_fw): f32 is allowed,
      f64 fails.
    - Since STD-102 (`ww_si` on exact_units' integer kernel) all 16 builds are clean: 0 f64, 0 128-bit and 0 slow-path
      symbols, and the no-float group has 0 f32 helpers and 0 VFP instructions. Before STD-102 every build failed:
        - No floats, `thumbv6m-none-eabi`, `u32`: 14-15 f64 symbols (3.5-3.6 KB), 0 f32, 2 128-bit symbols (584 B), 5-7
          slow-path symbols (9.7-10.0 KB); `u32+u64` had one f64 symbol more.
        - No floats, `thumbv7em-none-eabihf`, `u32`: 14-15 f64 symbols (3.4-3.5 KB), 2 128-bit (520 B), 5-7 slow paths
          (8.1 KB), 20-22 VFP instructions.
        - Opted in: 16-17 f64 symbols (3.6-3.8 KB), 13 f32 helpers (2.0 KB) on thumbv6m, 2 128-bit symbols, 5-6 slow
          paths.
        - By crate (`fw-z`, `u32`, thumbv6m): compiler_builtins 4.2 KB, exact_units 5.0 KB, ww_si 5.0 KB.
- ✅ **TEST-34 Zero-cost check** · `v0.5` — `just zero-cost BASE_DIR` proves that a change leaves every API bundle and
  every firmware byte as it was. It runs `examples_mcu/fw_budget --snapshot DIR [--tree PATH] [--boards B1,B2]` on a
  base checkout the caller made and on this tree, then `--compare A B` (`src/zero_cost.rs`). The bundles come from every
  API crate (`tests/*_api`, `examples/*_api`, `ww_stdlib/*`, the evolution fixtures, root crates with `api_snapshots/`):
  the snapshot `ww api save` writes and the bundle of each root or trait `ww api ast` prints, each by the tree's own
  `ww`, kept under `DIR/bundles/` for a `diff -r`. The firmware part is the size and hash of `.text`, `.rodata` and
  `.data` of every bin of every `examples_mcu` board, in the feature sets of `just check-examples-mcu`, and of the flash
  budget fixture (TEST-30, Cortex-M0+, sync and `use_async`), at `fw-z` and `fw-3`. Each tree is copied into one staging
  directory per checkout (`~/.cache/ww-zero-cost/`, `--stage DIR`) and built there. v0 symbol names hash the absolute
  path of a dependency outside a board's workspace, so two checkouts would order code differently. Only changed files
  are written, so the second tree builds incrementally. `--compare` fails on any digest that changed or is in one
  snapshot only, naming the crate, or the board, build, profile, bin and section.

## Dropped and superseded

- **DOC-9 Features page for newcomers** — retired: the Introduction chapter "What WireWeaver does" (`docs/intro/what_it_does.md`, DOC-17) replaces the generated `docs/features_today.md`.
- **TEST-39 No features-page edit for another repository's landing** — retired with DOC-9's generated page.
- **TOOL-14 `ww monitor`, `ww stats`, `ww capture`, `ww explain FILE`** — removed with the unused `Recorder`; the tap hook (TR-14) and its decoder stay.
- **SW-1 Structs, plain enums and data enums** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-2 `Option` and `Result`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-3 `String` and `Vec<T>`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-4 Fixed size arrays, tuples and the unit type `()`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-5 Bit-aligned integers** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-6 Variable length numbers** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-7 Borrowed and owned types** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-8 Evolvable by default** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-9 `TailBytes` / `TailBytesOwned`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-10 `EitherAnyVec`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-55 `OptionAnyVec`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-68 Word-wide bit writer and reader** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-64 `Series` written straight from a `SeriesStore`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-63 Fast and small `Series` encoding on MCUs** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-62 `SeriesStore` and series size bounds** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-61 `RefVecBuilder<T>`: a list written in place** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-59 Tuple and unit structs in the derive** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-76 A refused value with its numbers** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-58 `validate = path` derive directive** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-57 `ArrayString<N>` / `ArrayVec<T, N>`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-11 Alloc writer** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-12 In-place builders** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-13 Binary format documented** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-14 Usable standalone** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-34 Smaller code on small CPUs** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-36 No length FIFO code for types without lengths** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-37 `RefVec` of plain numbers without the decode pass** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-38 Latched reads of `U1`..`U64` / `I2`..`I64` fields** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-41 First error in types that mix latched and other fields** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-44 Fixed-layout fast path** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-45 Bit fields and a variable last field in the fixed-layout fast path** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-46 Fixed head, sequential tail (`head_tail`)** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-79 Checked C views of fixed-layout and `head_tail` types** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-52 `head_tail` views and variant writers** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-53 Numbers through `fixed_layout::Le`, out of line on RISC-V** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-54 `#[cfg]` on `head_tail` enum variants** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-39 Byte-wise `memcpy`, measured, advice for very small targets** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-40 Bit reads stay out of the lengths in the last byte** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-81 An empty byte list writes no alignment in the borrowed derive** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-35 Exact `ElementSize` of enums** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-33 `UVlq64`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-19 Bounded lists and strings `MaxLen<T, N>`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-15 Handle end of buffer when reading evolved fields** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-16 `FutureVersion` enum variant** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-48 Bit-sized fields and variant payloads** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-47 `#[future_version]` variant by default** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-77 Store columns across a prefix change** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-78 A cheaper one-tag check for store columns** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-17 Const / magic type** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-18 Size-of-enclosing-type field** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-60 `Series<T>`: columnar compressed sequences of any derive type** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-42 `MAX_SIZE` on owned types** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-20 Sub-type numbers** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-21 Multi-dimensional arrays** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-70 Hot bit paths: no forced inlining at `opt-level = "z"`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-74 Reader and writer plumbing out of the serdes copies** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-22 Fuzz `shrink_wrap`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-23 Tuple enum variants evolution** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-65 Aligned plain `Series` columns** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-24 `INib32`: a signed nibble varint, zigzag over `UNib32`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-25 In-place builder for server handlers** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-26 Map support** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-27 In-place editing** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-28 Compression wrappers** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-29 Flatten support** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-30 `derive_shrink_wrap` on a whole module at once** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-56 Tri-state slots in `OptionAnyVec`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-1 `#[derive_shrink_wrap(..)]` attribute** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-2 Discriminant checks** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-3 `#[default = ..]` for evolved fields** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-4 `TailBytes` must be last** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-10 Generic arguments on user field types** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-14 Generics on derived types** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-15 `PhantomData` fields** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-17 `#[default = ..]` fields default in serde too** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-19 `#[wire(W)]` field attribute** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-21 `#[wire(W)]` beyond plain fields** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-18 `transparent` derive directive** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-20 Unit-typed fields cost what plain fields cost** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-11 Field type from a macro_rules `$T:ty` fragment** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-12 `Display` from doc comments** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-13 Sparse structs** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-5 `#[since = "w1.2"]` on fields** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-6 Check that `TailBytes` ends the outer type too** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-7 Prefix enum discriminants** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-16 Where clauses naming the borrowed lifetime, for owned types** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-8 `#[cfg(..)]` on enum variants** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-23 A field written as a user type** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-24 An enum's tag in a niche** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **DER-25 Narrow tag-only catch-all for `niche` enums** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-69 No core::fmt Debug of shrink_wrap types on a device** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-71 Unit variants of a mixed enum decode apart** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-72 `MaxLen<_, N>` checks through one helper** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-73 Panic-free indexing in BufReader / BufWriter** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **TEST-17 `shrink_wrap` code size bench** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-80 A small-field bit read without the word read** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **SW-31 `Delta` / `DeltaOfDelta`** — moved to shrink_wrap's own repository with its id: [romixlab/shrink_wrap FEATURES.md](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md).
- **STD-2 `ww_version`** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-3 `ww_si` and `ww_numeric`** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-4 `ww_date_time`** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-16 Common errors** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-23 `ww_si` / `ww_numeric` extended** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-38 `ww_si` 0.2: one generic `Quantity<U: Unit>`** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-37 `ww_si` units known only at run time** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-43 `ww_si` without wide integers on small targets** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-102 `ww_si` on exact_units' integer kernel** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-107 `AnyQuantity` by reference** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-110 `Timed.t` as a device point** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-116 Run-time scales in APIs** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-60 Angle, information and counted things as dimensions** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-59 Runtime `ww_si` improvements** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-53 `Volt` with a `u16` value fails to decode on a device** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-74 The runtime side catches up** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **EVO-4 Global traits referenced by hash** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **EVO-16 `ww_si::Dim` with angle, information and counted bases** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **EVO-36 `SIExpr` references** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **EVO-51 `Timed.t` as a device point on the wire** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **EVO-58 Typed, bounded calendar fields of `ww_date_time`** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **TR-31 `ww_crc`, one CRC crate** — moved to ww_base's own repository with its id: [vhrdtech/ww_base FEATURES.md](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md).
- **STD-42 `ww_tape`** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-117 `ww_tape` v2 describe: clocks, maps, typed items, dimensions** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-118 `ww_tape` v2 chunk blocks: self-locating, aligned, segment CRCs** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-119 `ww_tape` sample codecs: raw device formats, delta bit-packing, lz4 payloads** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-120 `ww_tape` event time codec: linear frame of reference, end modes, flags** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-121 `ww_tape` v2 summary blocks: event item tree, mergeable series summaries** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-122 `ww_tape` v2 index, finish and tail** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-123 `ww_tape` tape pieces** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-124 `ww_tape` positional reader** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-125 `ww_tape` track identity by name path** — moved to ww_tape's own repository with its id; its wire_weaver side (`ww_tape_bundle`, `track_key`, `tests/tape_identity`) is in vhrdtech/ww_tools: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-126 `ww_tape` payload codec: packed lengths, raw or lz4 payloads, salvage** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-127 `ww_tape` series tracks: kind, sample type, period, segments** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-128 `ww_tape` series summaries across a change of scale** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-129 `ww_tape` v2 format provisions: runs, media, duplicates, describe copies, codec bits** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-130 `ww_tape` ALP sample codec for floats** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-131 `ww_tape` hardening: no panics on file bytes, checked arithmetic, named caps** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-132 `ww_tape` resume after a crash, sinks, describe additions** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-133 `ww_tape` single-pass series summary kernels** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-134 `ww_tape` finished pieces end on 4 KiB** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **STD-135 `ww_tape` definitions and state near their use on track 0, format version 1** — moved to ww_tape's own repository with its id: [vhrdtech/ww_tape FEATURES.md](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md).
- **EVO-8 Snapshots of crates.io crates** — superseded by EVO-80: a host fetches a published crate's snapshot from
- **SRV-26 Device-side engine for I2C and SPI slaves** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **CLT-59 Crash call chain as `file:line`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **EVO-57 `ww_spi` typed numbers on the wire** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **EVO-59 `ww_logic_analyzer` typed numbers on the wire** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **EVO-60 `ww_user_info` caps bounded on the wire** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **EVO-61 `ww_onewire` on a new wire line** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **EVO-62 `ww_can_bus` on wire `w2.0`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **EVO-65 `ww_dfu` typed numbers on the wire** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **EVO-72 Capability limits bounded by their consts** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **TOOL-8 `ww` inspect / read / write all GPIOs on any device** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **TOOL-21 `ww pins tui`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **TOOL-28 `ww board rework set` / `clear`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **TOOL-29 Flashers check the board's reworks** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **TEST-20 DFU transcript 1L-UPD-STEP races** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-5 `ww_gpio`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-6 `ww_gpio_hl`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-7 Interrupt left enabled in `ww_gpio_hl`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-8 Prototypes** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-10 Device state machine trait** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-12 `ww_dfu` firmware update API** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-13 IO trait family** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-18 `ww_adc`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-19 `ww_pwm`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-20 `ww_onewire`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-21 `ww_logic_analyzer`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-22 `ww_signal_generator`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-24 `ww_firmware_info` / `ww_board_info` / `ww_uid` / `ww_user_info` device contract** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-25 `ww_counters` on `cnt` words** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-26 `ww_log` defmt over reliable streams** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-27 `reset-record-age`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-28 `ww_indication` lightweight rework** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-29 `ww_can_bus` on the stdlib idioms** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-31 Observable `ww_gpio` pin level** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-34 `ww_recorder`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-35 Slave data paths in `ww_i2c` and `ww_spi`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-39 `ww_block`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-40 `ww_sd`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-41 Frame splitters for byte streams** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-44 SPI slave data-ready line** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-45 Live registers in a slave's register map** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-46 More I2C slave addressing** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-47 `ww_pin_diag` pin tests** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-48 `ww_interned` strings as ids** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-50 `ww_indication` animations in phase** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-52 `ww_i2c` master errors and limits** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-54 `ww counters` against the rePort** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-76 `ww_i2c_hl` embedded-hal I2C over `ww_i2c`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-98 Recording a board rework** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-113 `ww_onewire` / `ww_uart` typed numbers** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **STD-114 `ww_can_bus` typed numbers** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
  its `.crate` archive on crates.io, or from the crate's repository.
- **STD-9 Stubs, for later: `ww_spi`** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **SRV-118 Holds on trait levels** — superseded by SRV-122, levels armed through the trait `Arming`: the same protection
  with ordinary calls and less flash. The hold requests, `ww_device::lifecycle`, `Hold` of the clients and `ww hold` are
  gone (EVO-119). Not in SRV-122: a holder's own safe values, a hold inside another hold of one program, and the name and
  error of each failed safe value. `#[lifecycle(..)]`, `#[safe(..)]` and `wire_weaver::lifecycle` stay (API-85).
- **SRV-119 Holds into a mounted module** — superseded by SRV-122: a module serves the calls of `Arming` itself, so `ww arm
  hub.motor` arms its level. Test `tests/mount_module/tests/it/ww.rs`.
- **SRV-50 Server call gate** — removed before any release: a board with a rework its firmware doesn't know refuses to
  boot (STD-101), so nothing is left to gate. It was `ww_codegen!(.., call_gate = true)` with the refusal
  `ErrorKind::Refused(reason)` at error site 10; its conformance case `client_server.error.refused` is withdrawn.
- **CLT-37 No millisecond per request from the accumulation window** — superseded by request priority (CLT-50) and the
  fine window timer (CLT-53): default traffic waits for the window, never longer, and a request that must not wait says
  so with `.urgent()`.
- **API-25 Refactor codegen to use an IR** — decided against: the conformance matrix (TEST-23) keeps the two wire-layout
  engines byte-identical instead. `shrink_wrap_derive` can't depend on `ww_self` (a bootstrapping cycle), and the
  dynamic path and generated C (API-26) compute the layout from the introspection model. If they drift, a
  dependency-free crate of layout rules called by both breaks no cycle.
- **STD-30 `ww_gpio` port access** — moved to ww_stdlib's own repository with its id: [vhrdtech/ww_stdlib FEATURES.md](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md).
- **EVO-32 Conversions between unchanged types of two versions** — superseded by EVO-37: the lines of one API live in
  one crate and share unchanged types from one module, so nothing needs converting.
- **API-15 Return streams from functions** — superseded by API-31 stream functions: `#[stream(T)] fn name(args)`
  opens a stream with typed arguments and result.
- **Document things** (old notes) — superseded by `docs/serdes/shrink_wrap.md` and `docs/evolution/rules.md`; the notes
  described an earlier format (field ids, `vlu16n_rev`), and their remaining ideas moved to their areas.
- **LEB numbers** — superseded by `UNib32` and `UVlq32` (`ULeb128` is still in the derive AST, unimplemented).
- **Field ids** — decided against: fields are identified by position, and ids would add confusion next to flag
  relocation. The `id` leftovers in `shrink_wrap_derive/src/transform/` can go.
- **Option and Result taking two id numbers** — dropped with field ids; flags are separate fields.
- **Put length in front into a specified field** — done as `UVlq32Backfill`.
- **CLI common blocks AST generation** and **excluding common blocks from the AST** — done as API snapshots.
- **Compatibility check using AST signatures on connect** — done.
- **Introspect as a trait, removed from `ww_client_server`** — won't do.
- **WebUSB descriptors** — dropped: only some browsers support WebUSB, and it needs separate host support; NCM is the
  better path, especially with pre-programmed unique IPs.
- **API-56 Care marker on switching writes** — folded into API-58 as the `actuate` effect.
