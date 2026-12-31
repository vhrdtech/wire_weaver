## Unreleased

### Breaking

- The hold requests are gone, `ExtendedKind::Hold` with `HoldOp` and its types: arm levels through `ww_arming::Arming` (SRV-118, EVO-119).
- `hold::write_hold`, `RequestKind::hold`, `from_hold` and `request::hold` are gone with them; `hold::WithoutHost` and `HoldRefusal` stay (SRV-118).
- The feature `lifecycle` is gone: use `hold-terms`, which `ww_device`'s `arming` turns on (SRV-118).
- `HOLD_SINCE` is gone: compare with `WireVersion::new(3, 2)` (SRV-118).
- `WrongState` at a level that must be armed says "not armed", not "needs a hold": change tests of that text (SRV-122).
- `mount::MountRequest` has a field `api`: set it to `None` where you build one (SRV-129).
- `dispatch::Dispatch` is built with `Dispatch::new`: it also carries the API a request names (SRV-129).
- `mount::MountAnswer` has a variant `Changed`: add it where you match every variant (SRV-129).

### Changed

- Module `terms` has what holds and `Arming` share, such as `HoldRefusal`; `hold` still exports it (SRV-122).
- `mount::request_at` passes boxed bodies and contexts on as they came: newer fields kept, unreadable ones reach the far end.

### Fixes

- `max_len::call_request` counts the priority and context flag: a call without arguments needs one byte more (SW-19).
- Decoding an `Event` takes 520 B of stack on thumbv7m at `opt-level = "z"`, was 6.6 KB, and 738 instructions, was 5 130: a decoded `Event` is 100 B, was 776 B (shrink_wrap SW-87, a decoded `Series` without its column cursors). Same bytes.

### Performance

- `hold::holder_name` cuts a name without a panic path, which links the Unicode tables of `core::fmt` (SRV-118).
- `Request::at_once` changes the request in place, without a second copy on the stack (CBUS-3).

### Features

- Feature `brief-paths`: a small server steps over crate names in paths, and refuses such a path as before (SW-19).
- Feature `lock`: a device without `std` can send `ErrorKind::Denied`, with `locked()` and `dispatch::write_denied` (CBUS-26).
- `util::ser_written_event` writes the `Written` answer without linking every event kind (SRV-81).
- `err_seq::MOUNT_REQUEST_TOO_LONG`: a request by a global path didn't fit with its path into a slot, nothing ran (SRV-129).
- `Request::at_once_in_mount`: what a dispatcher with mount slots serves, and the API the request names (SRV-129).
- A server with a mount slot, built without the feature `mounts`, is a compile error that names it (SRV-129).
- `ExtendedKind::InMount`, `mount::ApiTag`, wire version w3.3: a request names the API of its mount slot; feature `mounts` (SRV-129).
- `ExtendedKind::InLoad` and `RequestKind::in_load`: a commit names the load of the slot that its values were staged in (SRV-129).
- `mount::ApiTag` is `ww_api::mount::ApiTag`, exported again: `wire_weaver` can name it too (SRV-129).
- `MountRequest::path_op` and `RequestKind::path_op` turn a wire request into a `PathOp`, keeping the APIs it names (SRV-129).
- `path_op::slot_failure_error` answers a slot's `MountChanged` to clients as `ErrorKind::MountChanged` (SRV-129).
- `ErrorKind::MountChanged` and `dispatch::mount_changed`: the refusal of a request built for another API (SRV-129).
- `RequestKind::innermost` finds what a request does through up to 8 mount slots; `target` uses it (SRV-129).
- `err_seq::ARM_AT_ONCE` and `dispatch::write_arming_refused` answer a call of `Arming` that would run later (SRV-122).
- Feature `hold-terms`: `Millis`, `HoldRefusal` and what else holds share with `Arming`, without the engine's requests (SRV-122).
- `dispatch::write_needs_hold`, `own_request` and `StartNotWritten` serve generated servers without holds (SRV-118).
- `RequestForm::Hold` and `request::hold` describe the requests of holds (SRV-118).
- `ExtendedKind::Hold`, module `hold`, wire version w3.2: a program holds a trait level; feature `lifecycle` (SRV-118).
- `RequestKind::Extended`, the last kind number, carries an `ExtendedKind`: every new request kind goes there (SRV-118).
- A server with levels to hold, built without the feature `lifecycle`, is a compile error that names it (SRV-118).
- `AtQueue::forget_if` and `Held::forget_where` take waiting requests out of a queue by their bytes (SRV-118).
- `RequestWriter::to_stream` writes stream, observe and sink requests in place; `util::read_routed` finds an event's path (CLT-127).
- `dispatch::SharedAsk`: what a request asks of a server's shared entry (SRV-116).
- `builder::RequestWriter` writes a request with its arguments in place; `util::read_queued` reads a `Queued` event (CLT-14).
- `request::RequestInfo`: the types and longest messages of one request, implemented by generated code (CLT-117).
- `max_len`: the lengths of trait paths, stream opens, observe requests and answers with errors (CLT-117).
- `target::observed`: the properties an `Observe` asks for; `ObserveMode` converts from and to `wire_weaver::observe::ObserveMode` (CLT-111).
- `dispatch::write_whole` and `reply_event`: a reply longer than the scratch buffer, written whole into its own (SRV-107).
- `ErrorKindOwned::meaning`, and `ErrorOwned`'s text ends with it: what the error means to the person who sent the request (SRV-105).
- `held::Held`: the store of messages that wait for a shared time, now shared by `timed::AtQueue` and Chorus (CBUS-3).
- `held::Held::forget_if` forgets the messages of the connections a closure names (CBUS-2).
- `builder::write_request`, `util::read_reply`: write a plain request and read its reply without the full codecs (CBUS-3).
- `util::ErrorBytes`: an `Error` with its kind as bytes, relayed without the codec of every `ErrorKind` (CBUS-3).
- `err_seq::BUS_TOO_LONG`: a bus request longer than its node's buffer (CBUS-3).
- `Error` and `ErrorKind` implement `Clone`, so a Chorus message holding one can be boxed (CBUS-1).
- `staged`: shadows of staged properties and the answer of a commit, used by generated servers (API-66).
- `RequestKind::Commit` applies the staged values at or under its path (wire w3.1, API-66).
- `RequestKind::At` runs a request at a shared time, `EventKind::Queued` says how long it waits (feature `timed`, API-66).
- `timed::AtQueue`: the const-size static queue of timed requests, each kept with its caller's `ConnectionId` (API-66).
- `ErrorKind::ClockNotLocked` and `AtQueueFull`: an older client gets their text (API-66).
- `dispatch::DetailType`; `reply_*` take any detail type, written through one `common_error` (SRV-98).
- `StreamCursor` converts from and into `wire_weaver::stream::Cursor`; `StreamOpened::of_session` answers a local trait's session (CLT-77).
- `dispatch::write_whole`, `WrAction::Whole`, `err_seq::mount::REPLY`: a mount slot's reply sent whole as the request's reply (SRV-66).
- `dispatch::ObserveFailed`, `failure_error`, `err_seq::OBSERVE_WATCH`: an observe request refused by a local trait's error (CLT-58).
- `RequestContext::principal`, `forwarded::ForwardedPrincipal`: a forwarder passes on whom its hook let a request run for (SRV-95).
- `Request::peek_is_global`, `dispatch::version_compatible`: tell a global path without decoding the request (SRV-82).
- `MountPrefix::rewrite` returns the event's seq, path and whether it ends or closes; `forwarded::forwarded_context` (SRV-81).
- `mount::PathStore`, `PathArray<N>`, `MountRequest::prefix_in`: mount prefix rewrite in `no_std` without a heap (SRV-80).
- `forwarded::ForwardedPeer`, `RequestContext::forwarded_for`: the client a mount forwarder sent a request on for (SRV-79, EVO-85).
- `RequestContext` leaves trailing defaults off the wire (`elide_defaults`): contexts without `forwarded_for` keep their bytes (EVO-85).
- `err_seq::MOUNT_BACKEND_GONE`, `MOUNT_QUEUE_FULL`, `MOUNT_TOO_LONG`: sites of a mount forwarder's own answers (SRV-78).
- `mount::MountPrefix`, `request_at`, `MountRequest::forward_into`: header-only prefix rewrite of requests and events crossing a mount slot (SRV-77).
- `Request` and `RequestKind` are `Clone` (SRV-77).
- `mount::MountRequest` and `mount::MountAnswer`, what a mount slot's handler takes and answers; `err_seq::mount` sites (SRV-76).
- `ErrorKind::Unavailable` and `MOUNTS_SINCE` (wire w2.2): an older client gets `UserStr("unavailable")` (SRV-76).
- `dispatch::failed` answers a `call::ErrorKind::BadIndex` failure with `BadIndex`; `err_seq::LEVEL_INDICES_FAILED` for valid indices that failed (CLT-58).
- `target::target` reads what a request does where (`Access`, `Place`, `TraitRef`), for claims and authorization (SRV-46).

### Documentation

- Crate-level docs.

### Breaking

- `dispatch::reply_call`, `reply_get` and their variants take the wire type as a parameter: rebuild generated servers (SRV-121).
- `dispatch::send_common_error` sends on the `ReplyTo` route, with the request's connection (TR-28).
- `dispatch::common_error` is generic over the detail type and takes the handler's `CommonError<D>`, was `&RawCommonError`: 80 to 90 B less flash at `fw-z` with a typed detail (API-80).
- Wire `w3.0` (`GENERATION` 3, EVO-101): `ErrorKind::Common` holds `RawCommonError`, a text or typed detail (SRV-98).
- `MountAnswer<'r>` gains `Replied(&'r [u8])`: slot handlers return `MountAnswer<'_>`, matches add the arm (SRV-66).
- `ErrorKind::Denied` holds an optional `reason`; without one it encodes one byte more (EVO-96, SRV-94).
- `forwarded::forwarded_context` takes the principal to pass on (SRV-95).
- `target::Target` borrows the request and has `payload`: a call's arguments, a write's value, a sink item (SRV-93).
- `mount::MountPrefix<S>` is generic over its `PathStore`: `MountPrefix::new(vec)` is `MountPrefix::from_vec(vec)`, `join` returns `Result<&[ResourceIndex], _>` (SRV-80).
- `mount::RewriteError::PathTooLong`: a joined path past a `PathArray`'s capacity (SRV-80).
- `target::Access`, `Place` and `TraitRef` are `wire_weaver::authorize`'s, re-exported at the same paths (SRV-72).

### Miscellaneous Tasks

- The API snapshot refers to `ww_trace_context::TraceContext` (SRV-47), which has a snapshot of its own.
- Flash of a server after STD-16, `just flash-budget` on thumbv6m (before -> after): the floor 12826 -> 13270 B at `fw-z` sync, 13790 -> 14210 B async, 17090 -> 17790 B at `fw-3` sync, 18014 -> 18718 B async; 8 resources 15606 -> 16158 B (`fw-z` sync), 20822 -> 21498 B (`fw-3` sync); a property 108 -> 149 B, a call and a stream unchanged within 10 B: the common error event's writer is linked once per server, the handler's `Ok` path moves nothing new.
- Crate moved from `ww_stdlib/ww_client_server` to the repo root, beside `ww_link` and `ww_framer` (architecture-layers.md R5): framework by content, not a standard API. Name and version unchanged; `repository` now points at `wire_weaver` instead of `ww_stdlib`.

### Breaking

- Wire (EVO-84, SRV-47, line `w2.1`): `Request::reserved` is `Request::context`, the flag of an optional `RequestContext` (`trace: Option<wire_weaver::TraceContext>`, `deadline: Option<Millis<UNib32>>`) read lazily through a `RefBox`; without `std` the field stays a `bool` and a firmware links no decoder. `false` is the old bytes, so a request without a context is unchanged; a sealed case that set the reserved bit now reads as a context (`wire_change`). A client sends a context only to a server that announced it reads one. Appended with `std`: `RequestKind::Cancel { seq }` (12) and `ErrorKind::Denied`, `DeadlineExceeded`, `Cancelled`, `Internal` (19..22) at the new sites `err_seq::REQUEST_DEADLINE` (64), `REQUEST_CANCELLED` (65), `REQUEST_DENIED` (66). `WIRE_VERSION`, `CONTEXT_SINCE`, `model_reads` and `ErrorKind::for_client` turn a new kind into `UserStr` with its text for an older client. Code building a `Request` writes `context: Default::default()` (`None` with `std`) instead of `reserved: false`; exhaustive matches on `RequestKind` and `ErrorKind` need the arms. Firmware flash shrinks 0..48 B (`just flash-budget`): multi-request items no longer copy the bit.
- Wire (EVO-83, SRV-12): `ErrorKind::Overloaded`, appended after `Common`, at `err_seq::REQUEST_OVERLOADED` (63), built by `Error::overloaded()`: a host server refused the request for its load before any handler ran. An older host reads it as `Unknown`; the line stays `w2.0`. Exhaustive matches on `ErrorKind` need the arm.
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- Wire (EVO-81): a `MultiCall` or `MultiWrite` request with an empty `MultiArgs::Same` or `Different` list, written by the borrowed `Request`, is one byte shorter (no padding byte), as a std host's `RequestOwned` always wrote it. Not a break: `MultiArgs` is size-delimited, so readers before and after read both forms as the same request and a device answers both the same; events and replies are unchanged. The wire line stays `w1.0`. Code needs no change.
- `dispatch` (STD-16, SRV-63): `reply_call` takes `RpcResult<Result<T, CommonError>>`, new `reply_call_result` for `Result<T, Error<E>>` (the API's `Err` in the value as before, a common error as the `ErrorKind::Common` event at the handler site), `reply_get_common` / `reply_set_common` replace `reply_get_unit_err` / `reply_set_unit_err` and `write_unit_user_error`, new `reply_open_plain(_result)`, `common_error`, `send_common_error(_blocking)`, `ser_common_error_event`.
- Wire (STD-16, `w2.0`, `GENERATION` 2): `ErrorKind::Common(CommonError)`, appended, carries the common error every item can answer with (`ww_error::CommonError`: `Busy`, `InUse`, `Unsupported`, ...); `ErrorOwned::common()` reads it, `ErrorOwned` displays it by its text (`In use by USART2 (common error at item site 2 (handler))`), `dispatch::common_error` writes it as a reply. Exhaustive matches on `ErrorKind` need the arm. Depends on `ww_error`.
- Wire (EVO-76): `Request::priority` is a `U3` (`wire_weaver::Priority`, 8 levels, `NORMAL` 2, urgent from 4) followed by a new `reserved: bool`, the same 4 bits after `seq` that the `Nibble` took. The reserved bit is written `false` and ignored on read, kept for a later use beside the priority. A default request has the same bytes as before (`NORMAL`'s 3 bits and the reserved 0 are the old `NORMAL` nibble); other levels read differently, so hosts, devices and hubs are rebuilt together. Code building a `Request` by hand writes `priority: Priority::NORMAL.to_wire(), reserved: false`. `Request::peek_priority` reads the 3 bits. Flash: a server with no other bit field links shrink_wrap's word read for it, the one-method floor on a Cortex-M0+ is 260 B larger at `opt-level = "z"` (12558 → 12818 B, `just flash-budget`); images that read bit fields already move by -60..+72 B.
- Wire (EVO-73): the device declares a compressed stream's codec, the host decodes it. `RequestKind::StreamOpen` (and `RequestKindOwned::StreamOpen`) replaces `codecs: Option<stream::StreamCodecs>` with one bit, `raw: bool` (send the items as they are, even when the device compresses the stream), and `stream::StreamCodecs` is removed. `stream::StreamCodec` gets a written `#[future_version] Unknown(u8)` for a codec of a newer version and stays `final_structure`, so `StreamOpened::ser_head` still writes it in place before the result. As an `Unsized` enum its size would go to the back of the buffer and share a byte with the result's own sizes, so the in-place answer would differ from the serialized `StreamOpened` (checked with real bytes). The price: an older host can't skip a newer codec's fields, so after `Unknown` the rest of the answer is not the result; such a host doesn't need it, it opens the stream again with `raw`. `StreamOpened::codec` is now the device's statement of what the session's events carry. Code building `StreamOpen` by hand writes `raw: false` for `codecs: None`; a `match` on `StreamCodec` needs an `Unknown(_)` arm.
- Features `multi` and `streams` (SRV-60), on with `std`, off in a firmware built with `default-features = false`: `multi` holds `RequestKind::MultiCall`, `MultiRead`, `MultiWrite`, `MultiIndex`, `MultiArgs` and the `multi_req` module; `streams` holds `RequestKind::SinkWrite`, `SinkWriteUnits` (with `sink_write` / `as_sink_write`), `EventKind::StreamItem`, `StreamSideband::Ack`, `Resend`, `Query` and `stream::ser_stream_item_event`. Plain streams, `StreamOpen`, observe and introspection stay in every build. The wire is the same: the discriminants are written out (`RequestKind` 0..11, `EventKind` 0..5, `StreamSideband` 0..7), so every build numbers what it has the same. A firmware with a server generated with `multi_req = true` turns on `multi`, one with counted or reliable streams or credit sinks `streams` (on `ww_stream` too); without it the generated code stops with a compile error that says so. A one-method server on a Cortex-M0+ at `opt-level = "z"` is 1652 B smaller (14238 → 12586) and decodes a plain request in about 12 % fewer instructions; the tables (flash, QEMU instructions, STM32H725 cycles, both opt-levels) are in `docs/serdes/code_size.md`.
- `RequestKind` and `StreamSideband` get `#[future_version] Unknown(u32)`: a request kind or sideband message from a newer version, or one this build left out, reads as `Unknown(d)` (nothing past the discriminant is read) instead of failing the request. The generated server answers it with `OperationNotSupported` at the new request site `err_seq::REQUEST_KIND_UNKNOWN` (61), and a sideband `Unknown` with `OperationNotSupported` at the item's `KIND_NOT_TAKEN` before a plain stream's or sink's sideband handler sees it. Code matching these enums exhaustively adds the arm.
- Resource paths are typed (STD-115), the same bytes on the wire (the conformance cases `client_server.request.absolute_path`, `.global_path`, `client_server.event.stream_data_path` and `client_server.multi_index.list` hold the bytes of the bare `UNib32` paths): `PathKind::Absolute::path`, `GlobalCompact::path_from_trait` and `GlobalFull::path_from_trait`, the `path` of `EventKind::StreamData`, `StreamSideband`, `StreamItem` and `PropertyUpdate`, and `MultiIndex::List` hold `ResourceIndex`es. `PathKind::absolute` and `PathKind::global` take `&[ResourceIndex]`, as do `util::ser_stream_data_bytes_event`, `util::ser_stream_sideband_event`, `stream::ser_stream_item_event`, `stream::ser_stream_data_event` and `observe::ser_property_update_event`; `dispatch::Dispatch::path`, `dispatch::GlobalTrait::path` and `dispatch::global_full_path` are `[ResourceIndex]`, `MultiIndex::iter` yields `ResourceIndex`es. New `resource_path([0, 3])`, a `const fn` building a path from its numbers. `MultiIndex::Range` stays `Range<UNib32>`: a range in the API model holds only a plain number. Code building a path writes `resource_path([..])` or `ResourceIndex::new(UNib32(n))` and reads an element with `.get().0`.
- Typed numbers (STD-115), the same bytes on the wire (each a transparent `Fixed` or `Index` of the old storage; the crate's golden-byte tests and `stdlib_evolution` say so): observe periods are `ww_si::Micros<UNib32>` and lose their `_us` (`ObserveMode::OnChange { min }`, `Periodic { every }`, `OnChangeOrBeat { min, max }`, `Samples { every, max_age }`); `ObserveRequest::budget` and `ObserveGranted::budget` are an `observe::Budget` (`Fixed<BytePerSecond, One, UNib32>`); `ObserveEntry::index` and `ObserveRefused::index` and `MultiCall` / `MultiRead` / `MultiWrite::in_each_array_id` are a `ResourceIndex` (`Index<units::Resource, UNib32>`, new `units::Resource` marker, a base of this crate); `EventKind::PropertyUpdate::missed` is a `Count<Event, UNib32>`; `RequestKind::StreamOpen::max_age_us` and `StreamOpened::max_age_us` are `max_age: Option<Micros<UNib32>>` (`StreamOpened::with_max_age_us` is `with_max_age(Option<Micros<UNib32>>)`); `StreamSideband::Ack::grant` and `Resend::grant`, `StreamCodec::Lz4::history` and `StreamOpened::capacity` are `Bytes<UVlq32>` (`with_capacity` takes `Option<Bytes<UVlq32>>`); `StreamStatus::in_flight` is `Bytes<UVlq64>` and `StoreStatus::used_bytes` / `capacity_bytes` are `used` / `capacity: Bytes<UVlq64>`; `HeadExt::clock_epoch` is an `Index<Boot, UVlq32>`. Code building these wraps the number (`Micros::new(UNib32(40))`, `Bytes::new(UVlq32(4096))`, `ResourceIndex::new(UNib32(3))`) and reads it with `.get()`. Stream positions (`pos`, `units`, `lost`, cursors, `StreamStatus::next` / `oldest` / `newest`, `dropped_units`) stay plain: they count each stream's own unit. `SizeHint` and `User` stay plain (their unit is the stream users'). The crate re-exports `ww_si` (generated server code names `ww_client_server::ww_si`) and enables its `information` and `counting` features (types only).
- `RequestKind::Observe { cfg }` is a `RefBox<'i, ObserveRequest<'i>>` (SRV-54), read with `cfg.read()?`; `RequestKindOwned::Observe { cfg }` a `Box<ObserveRequestOwned>`. The bytes are the same, but only code that reads `cfg` links its decoder, so a server that observes nothing doesn't. Code building one wraps the request: `RequestKind::Observe { cfg: RefBox::new(&cfg) }`, `RequestKindOwned::Observe { cfg: Box::new(cfg) }`.
- Wire (CLT-50, EVO-14): `Request` has a `priority: Nibble` after `seq` (`wire_weaver::Priority`, re-exported here as `Priority`; 4 = `NORMAL` by default, 8 and up urgent). Every request is laid out differently: hosts, devices and hubs are rebuilt together. Code building a `Request` by hand adds `priority: Priority::NORMAL.nibble()`. `Request::peek_priority(bytes)` reads it without decoding the rest.
- Wire (API-55): compressed counted streams. `RequestKind::StreamOpen` gets `codecs: Option<stream::StreamCodecs>` before `args` (the codecs the host decodes; `None` gets events as they are), `stream::StreamOpened` gets `codec: Option<stream::StreamCodec>` before `result` (the one the device took, `StreamCodec::Lz4 { history }`, `with_codec`), and `stream::HeadExt` gets `codec_restart: bool` (`#[default = false]`, wire-compatible; `HeadExt::CODEC_RESTART`). Devices and hosts with counted or reliable streams or credit sinks are rebuilt together; Rust code building these by hand adds `codecs: None`, `codec: None`, `..HeadExt::default()`.
- Wire (API-34): credit sinks are on the stream protocol, the old credit messages are gone: `StreamSideband::Credit`, `CreditQuery` and the old `Resend { have, grant }`, the `CreditWrite` write payload and the `credit` module (`SinkCredit`, `POS_MODULUS`, `MAX_WINDOW`, `wire_pos`, `extend_pos` are in `ww_stream::sink` now). `StreamSideband::ResendFrom` is renamed `Resend { from, grant }`. Dropping three variants renumbers `StreamSideband`'s discriminants (`Ack` 8 -> 5, `Resend` 9 -> 6, `Query` 10 -> 7; an `Ack` of `have` 0 is `50 00 a0 00`): devices and hosts with reliable or counted streams or credit sinks are rebuilt together. `Open` stays for plain sinks (and a credit sink's handler gets it when a session starts). Error site 8 (`err_seq::CREDIT_POS`) is gone and not reused; `Site::name` still names it for older firmware. `err_seq::sink` gets `OPENED` and `STATUS`.

- Wire (API-34): `StreamSideband::Ack` and `Query` take `backfill` first, so its flag fills the nibble after the discriminant: an `Ack` without a backfill run is a byte shorter (`80 00 a0 00`, with the discriminants of the change below `50 00 a0 00`, for `have` 0 and a 4 KiB grant), a `Query` too. Reliable streams on both sides must be built with this version; Rust code naming the fields is unchanged.
- Wire (API-34): `StreamOpened` gets `capacity: Option<UVlq32>` before `max_age_us` (a credit sink's buffer, `None` for streams, `with_capacity`). An open answer is as long as before; a batched stream's (with `max_age_us`) has other bits in its flag byte. Code that builds `StreamOpened` by hand adds `capacity: None`.
- No `NumericValue::U64` on devices: `ww_si` is pulled in with `time` and `u32` only, no longer `u64`. Stream heads
  and observe timestamps are `Second { Micro, U32 }` on a device; every `NumericValue` (and `NumericValueStore`
  payload) used to be 64-bit on every firmware that depended on this crate. Hosts get `U64` through `std`
  (`ww_si/host`, the device time unwrapper). The wire is the same: a device without `U64` reads one as
  `EnumVariantDisabled` and answers with an error. A firmware that relied on getting `U64` through this crate
  enables `ww_si/u64` itself. On the STM32H725 `shared_clock_cycles` bench: 7.7 KB less flash (94 672 to 86 948
  bytes), `NumericValue` 16 to 8 bytes, the 32-sample FOC level store (21 properties) 6048 to 3360 bytes.

- Batched observe (API-39): `observe::ObserveMode::Samples { every_us, max_age_us }` (every sample, or one per
  `every_us`, in batches at most `max_age_us` old; only for `+observe+batched` properties), and the observe slot
  type of such a property, `observe::Batched<'i, T> { One(T), Samples(Series<T>) }` / `BatchedOwned<T>`, with
  hand-written serdes: a `u4` tag, then the value, or the series from the next byte. The samples of a level share
  one time column per update (API-49): `EventKind::PropertyUpdate` gets `sample_times: Option<Series<Second>>`
  (after `missed`), one time per sample of every `Samples` slot; `BatchedOwned::into_samples(t, sample_times)` pairs
  them (`Error::MalformedSeries` when the counts differ). `ser_property_update_event` takes the encoded
  `sample_times`. `BatchedOne` / `BatchedRaw` / `SeriesRaw` write the same bytes from a borrowed value or an encoded
  series (devices). An old device reads `Samples` as an unknown mode and refuses that entry; `PropertyUpdate` is
  wire-incompatible with hosts and devices built before.

- Batched streams (API-41): `RequestKind::StreamOpen` gets `max_age_us: Option<UNib32>` (how old a batch may get on
  the device before it is sent, the host's latency choice; before `args`) and `stream::StreamOpened` gets
  `max_age_us: Option<UNib32>` (what the device granted; before `result`), with `StreamOpened::with_max_age_us`.
  Wire-incompatible: devices and hosts are rebuilt together. New `stream::ser_stream_data_event` (a `StreamData`
  event of a plain stream written in place, as `ser_stream_item_event` does for positioned ones).

- **Breaking:** credit-sink positions wrap on the wire (API-42): `CreditWrite::pos` and the positions in
  `StreamSideband::Credit`, `CreditQuery` and `Resend` are sent modulo 2^28 (`credit::POS_MODULUS`), so a session has
  no size limit (was 4 GiB) and a write's position never takes more than 4 bytes. The wire types are unchanged and a
  session under 256 MiB has the same bytes; a longer one needs both sides updated (an old host fails at 4 GiB, an old
  device stalls after 256 MiB, a new device drops a position of 2^28 or more as `CreditVerdict::Invalid`).
  `SinkCredit` counts in `u64`: `have()`, `freed()` and `limit()` return `u64`, `on_write()` and `query()` take the
  wire position. A buffer is at most `credit::MAX_WINDOW` (64 MiB): `SinkCredit::new` and `sized_for` panic above it
  (a compile error in a `const`), `try_sized_for` returns the new `SinkCreditError` (replaces `BufferTooSmall`,
  which is now its `BufferTooSmall` variant, next to `BufferTooLarge`), `set_capacity` returns
  `Result<(), SinkCreditError>`. New: `credit::wire_pos()`, `credit::extend_pos()`, `SinkCredit::open_at()` (tests
  of long sessions), `CreditVerdict::Invalid`.

- `ErrorKind` gets `Unknown(u32)` (SW-47): a framework error from a newer device decodes instead of failing the reply.
  `MultiIndex` is `no_future_version`: an index form the device doesn't know fails the request.
Wire-incompatible with 0.1.0.

* `PathKind::GlobalFull` carries `trait_name: &str` after `gid`: a crate can define several traits, its name and
  version alone don't say which one (API-20). `PathKind::global()` takes the trait name after the compact id.
  Only requests with a `GlobalFull` path change on the wire, no released server served them.
* `Request::seq` is `UVlq32Backfill` and `Event::seq` is `UVlq32` (were `u16`): seq numbers up to 127 take 1 byte
  instead of 2, and up to `u32::MAX` are possible. `Request::set_seq()` takes a `u32` and returns the slice to send,
  without the unused part of the 5-byte placeholder; send that slice instead of the whole buffer.
  `EventBuilder::new()`, `util::ser_ok_event()`, `ser_err_event()` and `ser_unit_return_event()` take a `u32` seq.
  Unused `Seq` removed.
* `RequestKind`: `MultiCall`, `MultiRead`, `MultiWrite` added (`MultiIndex`, `MultiArgs`); `Subscribe`,
  `Unsubscribe` and `ChangeRate` removed; `StreamSideband` takes a `StreamSideband`.
* `StreamSidebandCommand` and `StreamSidebandEvent` merged into `StreamSideband`, `ShaperConfig` removed.
* `EventKind`: `ReturnValue` and `ReadValue` merged into `Value`; `Subscribed`, `Unsubscribed`, `RateChanged` and
  `Introspect` removed; paths are `RefVec<UNib32>`.
* Payloads use `TailBytes` instead of `RefVec<u8>`, so their length is not encoded twice.
* `Error` and `ErrorKind` take a lifetime; `err_seq` is `UNib32`; `OperationNotImplemented` renamed to
  `Unimplemented`; `UserBytes` and `UserStr` added.

### Features

- `dispatch::failed` writes a handler's `Failure` as its error kind or common error; firmware links none of it (SRV-49).
- `err_seq::REQUEST_NOT_SHARED` (62): the shared entry of a server (SRV-65) refuses a request `is_shared` sends to the exclusive one.
- Hidden `__ww_require_multi!` / `__ww_require_streams!` macros, called by generated servers: a `compile_error!` naming the feature and the stream or sink that needs it, when this crate is built without it.
- A wire version, `[package.metadata.wire_weaver] wire = "w1.0"` in `Cargo.toml` (EVO-71), and `GENERATION` is its line, still 1: the evolution checker derives the wire bump of a change to the API model from the snapshot (`needs: wire w1.0 -> w2.0`), and the hello follows. The 0.2.0 snapshot (never published) is saved again with it.
- `ww_client_server::GENERATION` (EVO-23): the API model's generation, sent in the link setup hello; link setup decides on it, not on the crate version.
- `dispatch` reply paths shared by every type (SRV-55): `reply_call`, `reply_value`, `reply_get` / `reply_get_unit_err`, `reply_set`, `reply_opened` and `reply_open_plain` are `#[inline(always)]` and hand the value on as a `dispatch::ErasedValue` (a pointer and its type's serializer) to paths compiled once per server mode, so a firmware no longer has a copy of each path per value type. Same signatures, same reply bytes. Donguru's firmware is 17.2 KB smaller (332,184 → 314,972 B).
- `dispatch::GlobalTrait` and `dispatch::global_full_path` (SRV-53): the table a generated server without introspection looks `GlobalFull` paths up in, by `ww_global::trait_hash` of the request's crate id and trait name, then the crate version (same major, same minor before 1.0). No crate or trait names in a firmware's flash.
- `dispatch` errors written in place (SRV-52): `Dispatch<'d, MULTI>` is the context a level gets (request, path, `before`: the writer's state where the reply starts, `in_multi`), `WrAction` is fieldless (no event kind builder; `Failed(shrink_wrap::Error)` when not even the error fits), `err(wr, d, err_seq, ErrorKindDiscriminants)` writes the error at `d.before` and returns `WrittenErr`; `err_kind`, `write_error_at` and `start` (the kind's nibble) with it. The reply paths take `(wr, d, ..)`; `DispatchResult`, `ReplyKind` and `error` are gone. `builder::EventKindBuilder::at(state)` resumes a kind whose nibble was written at `state`.
- `dispatch` (SRV-51): the shared paths of the generated server dispatcher, `#[inline(never)]` and generic over the value and user error types, so a firmware has one copy per type instead of one per resource: `reply_call`, `reply_get` / `reply_get_unit_err`, `reply_set` / `reply_set_unit_err`, `reply_value`, `reply_ok`, `reply_opened`, `reply_open_plain`, `reply_sideband`, `write_error`, `des`, and the cold error constructors `err` and `error`. `WrAction<K>` and `DispatchResult<'a, K>` are the levels' result types (`K` is `EventKindBuilder`, or `Option<EventKindBuilder>` in a `multi_req` server, through `ReplyKind`). Generated code calls them; they are not meant to be called by hand. No wire change.
- `stream::StreamOpened::closed()`: the open answer of a stream without a session, every field zero or `None`.

- Events written in place for servers (SRV-54): `util::ser_value_event`, `util::ser_stream_data_bytes_event` and `util::ser_stream_sideband_event`, the same bytes as serializing the whole `Event` without linking `Event`'s serializer, which covers every `EventKind` (and with it the `Series<Second>` codec of observe and the `StreamHead` writer). `util::ser_err_event` and `util::ser_unit_return_event` write in place too, with the same signatures and bytes. `util::ser_ok_event` stays for hosts and tests. `err_seq::DEFERRED_EVENT_FINISH` is no longer raised.
- `RequestKind::SinkWrite { pos, data }` and `SinkWriteUnits { units, pos, data }` (API-34): a write to a credit sink with its position in units (modulo 2^28), the second for items of other than one unit; build and read them with `RequestKind::sink_write` / `as_sink_write`. A one-unit write is exactly as long as a `Write` of a `CreditWrite` was, in every request (a units flag would have cost a byte whenever the discriminant ends a byte); a byte sink's chunk of up to 127 units is one byte longer. `StreamCursor::session` is named by the sender: the host for credit sinks.

- `err_seq` module (SRV-22): the numbers of the error sites of a generated server (item steps, level, request and deferred return sites), `err_seq::Site` with `Site::of` and a `Display` (`item site 2 (handler)`); `Error::err_seq()`, `Error::site()`, `Error::kind()`, `ErrorOwned::err_seq()` / `site()`, and `Display` for `ErrorOwned` (`Unimplemented at item site 2 (handler)`). No wire change.
* `observe` module (API-38): `RequestKind::Observe { cfg: ObserveRequest }` asks the device to send a trait
  level's properties per `ObserveMode` (`Off`, `OnChange`, `Periodic`, `OnChangeOrBeat`) within a byte budget,
  answered with `ObserveGranted` (the clamped settings and the `ObserveRefused` entries);
  `EventKind::PropertyUpdate { path, t, missed, data }` carries any subset of a level's properties in one event,
  `ser_property_update_event` writes it with the data in place. Wire format: both variants are appended, old
  hosts never send `Observe` and so never receive a `PropertyUpdate`.
* `stream::StreamStatus` / `StoreStatus` (a read on a counted or reliable stream), `ser_stream_item_event` (a
  `StreamItem` event with its item in place), `StreamOpened::ser_head` (the stream function's result written in place
  after it), `ErrorKind::StreamNoSession` and `StreamStoreFailed` appended (API-31). Streams no longer use sideband
  `Open`, sinks still do until API-34.
* Counted and reliable streams (API-30), wire types in `stream`: `StreamHead` (position, `units`, `lost`, device
  time `t`, `HeadExt`) with a hand-laid encoding of 1 to 8 bytes for positions up to 2⁵⁷ (flags, the position's
  length and its top bit share the first byte, `units` costs nothing when 1), `StreamCursor`, `StreamOpened`; `EventKind::StreamItem { path, head, data }`,
  `RequestKind::StreamOpen { resume, args }` and `StreamSideband::{Ack, ResendFrom, Query}` with 64-bit positions
  in units, all appended. Depends on `ww_si` for the timestamp.
* `ErrorKind::TraitNotFound`: answer to a global trait path whose trait the device doesn't implement, implements in
  an incompatible version or only under a resource array (API-20).
* `max_len::{call_request, call_request_compact, value_event}`: `const fn`s giving the longest request that calls a
  method and the longest reply or stream event, from the arguments' or value's `MaxSize` (SW-19, API-18).
* Credit-based flow control for `#[credit]` sinks (API-28), counted in bytes of items (the serialized value of each
  write, never split; an empty item takes one position): `StreamSideband::Credit { have, grant }`,
  `CreditQuery { sent }` and `Resend { have, grant }` appended (existing variants keep their encoding),
  `CreditWrite { pos, data }` (data of a write to a credit sink, `pos` is the byte position of its first byte), and
  `credit::SinkCredit`, the sans-IO device side state that generated server code drives.
  `SinkCredit::sized_for(buffer_bytes, max_item_bytes)` (`const`, a compile error in a `const` when the buffer can't
  hold the largest item) and `try_sized_for()` (`BufferTooSmall` error) also cap the re-grant threshold so the
  largest item always fits after one; `SinkCredit::last_item_len()` tells a write handler what to `free()`.
  See `docs/api/streams.md`.
* `Request::peek_seq()` reads the seq of a serialized request without deserializing the rest.
* `EventBuilder`, `EventKindBuilder` and `ErrorBuilder`.
* `MultiIndex::iter()`.
* `MultiIndexOwned::iter_u32()`/`len()`/`is_empty()` (`std`, CLT-15), used by the client's generalized multi-request
  API (`wire_weaver_client::client::multi`).
* `PathKind::global()`.
* `COMPACT_VERSION`, using global id `ww_global::WW_CLIENT_SERVER`.
* `err_seq::REPLY_OVER_LIMIT` (60, a request site): the answer was longer than the link's message limit (CLT-55); `Site` names it. Not a wire change: it is a new number in the existing `err_seq` field.

### Fixes

- `err_seq::OBSERVE_ARRAY` (57) names what it means since API-63: every element table of a level under resource arrays observes another element (`Site::name`: "observe request: no free table for the array element").
* `MultiIndex::iter()` over a `Range` or `Mask32` panicked with `todo!()` (CLT-15), on a device that's host
  input: a `Range` yields `start..end` (none when `start >= end`), a `Mask32` its set bits, lowest first.
* `RequestKind::discriminants()` of `MultiWrite` is `Value`: it is answered with a value per index, like
  `MultiRead`. The docs of `MultiIndex` and `MultiArgs` describe the answer and the format of `MultiArgs::Different`.

* Depend on `ww_si`'s `time` feature (STD-23 gated `Second` behind it), needed for `stream::StreamHead`'s timestamp.

### Documentation

- Docs: product names written WireWeaver and ShrinkWrap in prose.

## [0.1.0] - 2026-01-07

### Features

* Request
* RequestKind
* PathKind
* Event
* EventKind
* StreamSidebandCommand
* StreamSidebandEvent
* Error
