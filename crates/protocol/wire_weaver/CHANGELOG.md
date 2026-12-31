## Unreleased

### Fixes

- `Resource::payload_text` shows an item of a sink of bytes as all its bytes, without reading a length (SRV-93).
- `MountChanged::of` finds no refusal in the error of a method that ran and passes another slot's on (SRV-129).
- An unread stream of a `MountCell` tells the newest load only, and keeps no backend that left (SRV-129).
- `MountCell` never tells two loads by the same count, whatever its backends count themselves (SRV-129).
- A hook sees a request's items from the model of the API that serves it, also when modules change meanwhile (SRV-129).
- A `SlotView` refuses a named API that isn't mounted before it asks a hook: nothing runs unseen (SRV-129).
- `lifecycle::micros_of`, and `Instant` in times below 1 s: no 64-bit division, slow on small CPUs (CBUS-23).
- `MountCell` drops ended `presence_changes` streams when a new one opens, not only at the next mount (SRV-114).
- `api_id::with_label` leaves out a label without room for one character, and stays within 126 characters (SRV-112).

### Breaking

- `lifecycle::Levels::check` and `CheckError` are gone: delete `check` from a `Levels` of your own (SRV-118).
- `lifecycle::ArmTable::version` is an `Option`: write `Some(..)` in a table of your own (SRV-122).
- `Resource::with_mount` is `with_mounts` with every slot passed; `Resource::mount` is the innermost one (SRV-130).
- `authorize::walk` takes a lookup of the mounted APIs, `Walk::slots` replaces `mount_at` and `mounted` (SRV-130).
- `PathOp::Introspect` and `PathAnswer::Api` are new variants: add arms to exhaustive matches (SRV-130).
- `slot::TaggedApi` has a field `load`: add it where you build or take apart one (SRV-130).
- `global_into_mount` returns `Result<Option<&[u8]>, ShrinkWrapError>`: write `Ok(None)` for `None`, pass on what `ModuleTraits` returns (SRV-129).
- A `SlotView` that names no API gets `MountChanged` from a slot that counts loads: call `api` or `for_api` first (SRV-129).
- Streams and observations opened through a `MountCell` end when its backend leaves or is replaced: open them again (SRV-129).
- `PathOp::InMount` is a new variant: write `op.in_mount(tag)` for paths into a slot, extend exhaustive matches (SRV-129).
- `lifecycle::Level` has a new field `key`: add it where you write one by hand (SRV-118).
- `api_id::ApiId` has a `board` field: add it where you build one by hand (SRV-112).
- `SlotView::write` returns `Written`: a typed refusal is `Ok(Written::Refused)`, no longer an `Err` (CLT-114).
- A hook is asked `Access::Read` of each observed property after `Access::Observe`; refusing it refuses observing (SRV-108).
- `PathOp::Observe` and `PathAnswer::Observed` are new variants: add arms to exhaustive matches (CLT-111).
- `WireWeaverSharedApiBackend::reply_room` is required: forward it to the generated one, as `is_shared` (SRV-107).
- `EventWriter.scratch` is a `Scratch`: build one with `EventWriter::new`, or `EventWriter::growing` (SRV-107).
- `EventOut::send_with` and `BlockingEventOut::send_with_blocking` take an `FnMut`: a growing buffer writes an event again (SRV-107).
- `im_promise` comes from its default branch: a crate naming it drops `branch = "next"` (CLT-101).
- `process_bytes` of both backend traits takes the caller's `CallContext`; `send_reply_*` take a `Route` (TR-28).
- `api_id::encoded_len` and `encode` take the short name; `ApiId` has a `short_name` field (API-81).
- `PathOp::Resume` and `PathAnswer::Positioned` are new variants: add arms to exhaustive matches (CLT-88).
- `call::CallError::Common` holds a `CommonCall`; `call::Error::common` takes `impl Into<CommonCall>` (CLT-93).

### Features

- `version_bytes::FullVersionBytes`: a crate name and version read as bytes, the same on the wire.
- `lock::NodeLock`: a locked device refuses lasting changes until a person at it opens its lock (CBUS-26).
- `Resource::mounts` tells a hook each mount slot a request passes, with its API, tag and load (SRV-130).
- `EventOut::is_gone`, also of sinks: whether the client on a connection is known to be gone (SRV-81).
- `SlotView::route` passes a request on into a slot for a hand-written `ByPath`, and keeps the slot's refusal (SRV-129).
- `SlotView::api_with_tag` answers the model and its API's tag together; `for_tag` names that API in requests (SRV-129).
- `MountCell` counts its loads in its presence, so clients name the API of their requests (SRV-129).
- `SlotView::enter` takes a request that names the slot's own API, as from a client; `PathOp::innermost` sees through (SRV-129).
- After `SlotView::api`, requests are for that API: another one mounted refuses them with `slot::MountChanged`, nothing runs (SRV-129).
- `SlotView::for_api` names the API by its hash; `MountBackend::request_for` compares and serves in one step (SRV-129).
- `MountBackend::serving` names what serves now: a request a hook allowed never runs in a module mounted meanwhile (SRV-129).
- `api_id::encode_into` writes the API id string at run time, for an API built at start (SRV-125).
- `Encoded<T>`: a handler returns an answer's bytes made at build time, without the encoder of `T` (SRV-121).
- `lifecycle::ArmTable` and `Level::element_at`: which levels of an API programs arm (SRV-122).
- `lifecycle::Gate::set_places` says at once which places are held and which act (SRV-118).
- `lifecycle::Level` has a `key`, a `LevelKey`: the name of a level for what a device stores (SRV-118).
- `max_message_len` of the message sinks and event outputs: the longest message they take (SRV-118).
- Module `lifecycle`: the trait `Lifecycle`, and what a generated server tells the engine about its levels (API-85).
- `WireWeaverSharedApiBackend::runs_beside`: requests of open streams and sinks to serve beside calls; none by default (SRV-116).
- `api_id::with_board` and `api_id::Board` put a board's number and revision, `b=b135b`, into the API id (SRV-112).
- `promise::Valued`: the promise stream of an open that returns a plain value (CLT-57).
- `PathAnswer::into_written`, `Written::error`, `by_path::write_error`: tell a done write from a typed refusal (CLT-114).
- `observe` module, `by_path::observable`, `level_at`, `SlotView::observe`: observe properties of a level by path (CLT-111).
- `Verdict::and_then`: the verdict of a request asked in two steps (SRV-108).
- `grow` module: `GrowBuffer` starts at 4 KiB, grows to a limit as a message needs it, and shrinks when idle (SRV-107).
- `by_path::decode_args`: arguments a server cannot read say so in words; `decode`'s text names the value (SRV-105).
- `Route`, `ReplyTo::connection`, `NodeId` and `Peer::Node`: a reply carries its request's connection (TR-28).
- Feature `promise`: `promise::Answer`, `Opens`, `Streamed` and `Transient` for call errors, under generated promise clients (CLT-102).
- `call::ErrorKind::is_transient`: unavailable, overloaded and past its deadline (CLT-102).
- `api_id_string!` takes an optional short name; `api_id::parse` reads `n=` and drops a name breaking the rules (API-81).
- `by_path::encode_positioned_timed`: a timed batched stream's items by path, each its `Timed` value (CLT-89).
- `Positioned::try_map_timed`: an item's time and value converted together (CLT-89).
- `PathOp::Open` opens counted and reliable streams with positions; `PathOp::Resume`, `SlotView::resume` continue them (CLT-88).
- `PathAnswer::into_positioned`, `Positioned::try_map`: the positioned items of an answer, and their values converted (CLT-88).
- Feature `enumset`: `EnumSet<E>` in API types, through shrink_wrap's `enum_set` (INT-27).
- `ServerTag`, `CallContext::server`, `with_server`: which tagged server a call came through, host only (SRV-100).
- `call::CommonCall`: a common error with the text a client rendered from its detail (CLT-93).
- `call::ItemSource`, `item_source`, `LocalItemSource`, `local_item_source`, `next_item`: the items a local trait's sink reads (CLT-76).
- `Authorized` asks the hook about each item a local trait's sink reads, with the item as its payload, and drops a denied one (CLT-76).
- `by_path` helpers that a generated `<Root>ByPath` decodes, calls and encodes with (CLT-90).
- `PathOp::Sink` and `SlotView::sink` write a sink's items by path; a slot asks each item (CLT-90).
- `authorize::walk` and `Walk` moved here from `wire_weaver_server`: the items and mount of a path (CLT-87).
- `slot::SlotView`, `MountBackend`, `MountCell`, `by_path::ByPath`: mount slots in process, gated by `Authorized` with payloads (CLT-87).
- `Denied::because`, `call::Error::deny_reason`: a refusal carries a reason; `Display` escapes its control characters (SRV-94).
- `Verdict::AllowFor`, `Principal`, `CallContext::principal`: the hook names whom a request runs for (SRV-95).
- `Authorized::with_api`: the hook reads in-process calls' payloads by the API's model (SRV-93).
- `Resource::payload_text` (feature `json`): the payload as ww_json text, cut at a given length (SRV-93).
- `authorize::Resource::payload`, `Payload`, `PayloadKind`, `item_model`: the hook sees a request's arguments, value or sink item (SRV-93).
- `stream`: `Run`, `Cause`, `Cursor`, `Session` and, with `std`, `Positioned`, the items of a local trait's counted and reliable streams (CLT-77).
- `EventBuffer` holds a request's events; its `EventQueue` implements `EventOut`, keeps reply priority; `serve`, `with_blocking_sink` (SRV-66).
- `BlockingEventBuffer`, `BlockingEventQueue`: a sync server's buffer, whose blocking sink need not be `Send` (SRV-66).
- `EventBuffer::max_message_len`: a message over the link's limit is refused when sent, so the call gets an error (SRV-66).
- `SerializedEvent`: a serialized event and its priority, what sinks send and `EventBuffer` keeps (SRV-66).
- `NoSink`, the sink of an async server's `EventBuffer`: its dispatcher carries no blocking sink's code (SRV-66).
- `EventBuffer<'b, M, S>`: the lock `M` is held only around bookkeeping, never while a message is serialized (SRV-66).
- `Sid`, `SidError`: a Windows account's SID by value, binary and text forms; `Peer::Windows { sid, pid }` (feature `std`), a named pipe's client (SRV-71).
- `global_into_mount` on both backend traits: rewrite a global path into an in-process module before dispatch (SRV-82).
- `authorize::Resource::mount`, `Mounted`: the mount slot a request goes into, with the backend's learned API (SRV-79).
- `CallContext::forwarded`, `forwarded_for`: the peer is a trusted mount forwarder's client (SRV-79).
- `authorize` (feature `std`): the authorization hook `Authorize` with `Verdict` (`Allow`, `Deny`, `Pending`), `Pending`, `Denied`, `Resource`, `Step`, `Access`, `Place`, `TraitRef` and `from_fn`, asked by a host server and by `Authorized<T, A>`, which every level's local trait is implemented for (SRV-72).
- The `std` feature takes `ww_self`, for the items' metadata a hook sees.
- `CallContext::for_request`: a connection's context for one request, its `seq` and `priority` set (TR-28).

### Performance

- Sending events keeps one copy of the event in the future, was two (CBUS-3).

### Miscellaneous Tasks

- `TraceContext`, `TraceId`, `SpanId` and `TraceFlags` live in the new `ww_trace_context` crate (SRV-47); `wire_weaver` re-exports them, paths unchanged.

### Documentation

- Crate-level docs, and a comment on every cargo feature (`std`, `defmt`, `serde`).

### Breaking

- `IntoOutput`, `RpcResult::output` and the `forward` helpers take the detail type `D` of common errors; new `forward::ResultAnswer` (API-80).
- `RpcResult`, `GetResult`, `SetResult` helpers take `CommonError<'_, D>`; details are `Detail::text(..)` (SRV-98).
- `authorize::Denied` is a struct and `Verdict::Deny` holds one: write `Denied::new()` for `Denied` (SRV-94).
- `CallContext` has a `principal` field (feature `std`): struct literals add `principal: None` (SRV-95).
- `MessageSink` and `BlockingMessageSink` have one method, `send(SerializedEvent)`, no `send_reply`: flush when `priority().is_urgent()` (SRV-66).
- `EventWriter::queued` is removed: pass `EventBuffer::queue()` to the dispatcher and run it in `EventBuffer::serve` (SRV-66).
- `process_bytes` takes `&mut EventQueue<'_>`, the sync trait's `&mut BlockingEventQueue<'_>`: impls drop their writer (SRV-66).
- `WireWeaverAsyncApiBackend::Lock`, the queue's `RawMutex`: `NoopRawMutex` in thread mode, else `CriticalSectionRawMutex` (SRV-66).
- `RpcResult`, `GetResult` and `SetResult` have a `Failed(Failure)` variant (SRV-49); an exhaustive match on them needs one more arm.
- `WireWeaverSharedApiBackend::process_exclusive_bytes(&mut self, origin, ..)` (SRV-12): the exclusive entry with the connection's origin, required; implementors forward it to the generated `process_request_from`.
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- `ww_si`, `ww_numeric`, `ww_version`, `ww_global`, `ww_error`, `ww_date_time`, `ww_keyed` and `ww_crc` come by git from vhrdtech/ww_base; a project that takes them by path or from this repository takes them from there.
- `ww_tape` comes by git from vhrdtech/ww_tape, with its benchmarks, fuzz targets and golden files; a project that takes it by path or from this repository takes it from there.
- Handlers answer common errors beside the API's error (STD-16, SRV-63): a method `-> Result<T, E>` returns `RpcResult<Result<T, wire_weaver::Error<'_, E>>>`, a plain one `RpcResult<T>` or `RpcResult<Result<T, CommonError<'_>>>` (`RpcResult::output`, `IntoOutput`), properties `GetResult<T, wire_weaver::Error<'_, E>>` / `SetResult<..>` and `CommonError<'_>` without an error type (the `()` error is gone); `wire_weaver::CommonError` is re-exported.
- The API crate prelude is the new `ww_api` crate (API-68): `wire_weaver` re-exports it (`wire_weaver::ww_api`, and its prelude is part of `wire_weaver::prelude`, so a server's `use wire_weaver::prelude::*;` still sees the macros, the `shrink_wrap` prelude, `CommonError` and `FullVersion`). Gone from the crate root: `wire_weaver::ww_error` and `wire_weaver::api_doc` (now `ww_api::ww_error`, `ww_api::api_doc`); `wire_weaver` no longer depends on `ww_error` or `wire_weaver_derive` directly. An API crate switches its dependency and import from `wire_weaver` to `ww_api`.
- `Priority` has 8 levels, `0..=7`, as CAN and Cyphal carry in a frame's ID (EVO-76): `NORMAL` is 2 (was 4), `URGENT` 4 (was 8), `HIGHEST` 7 (was 15); urgent is still `URGENT` and up, the upper half. `Priority::new` refuses and `saturating` caps above 7. `nibble` / `from_nibble` and the `Nibble` conversions are replaced by `to_wire` / `from_wire` and `From` conversions with `shrink_wrap`'s `U3`. Code that stored a raw level (`Priority::new(12)`) picks one in `0..=7`; code that named the constants needs nothing.
- `Context` holds a `CallContext` instead of `seq` and `priority` (SRV-48): 72 B more per server request context (80 B instead of 8 B). On the STM32H725 USB examples (`opt-level = "z"`) the dispatch frames are unchanged, the server task's static future grows by 72 B; the blinking example's flash by 132 B. `wire_weaver` depends on `exact_units` (for `Millis`, a type alias) and with `std` on `futures-core`.
- Deferred replies carry the request's priority (CLT-50, SRV-42): `ReplyTo` has a `priority` field, generated `<method>_send_return(out, reply_to, ..)` / `_send_return_blocking` take the `ReplyTo` (from `cx.reply_to()`) instead of its `seq`. `MessageSink` / `BlockingMessageSink` have `send_reply(message, priority)` and `EventOut` / `BlockingEventOut` `send_reply_with(priority, ser)` / `send_reply_with_blocking`, with defaults that send as `send` does; a sink that flushes by priority (`ww_device`'s) overrides them.
- `ValidIndices` gets `Unknown(u32)` (SW-47), an index form from a newer version: it contains no index and iterates
  over nothing. `DisconnectReason` gets `Newer(u32)` (its own `Unknown` stays). Exhaustive matches need the arm.
- `DisconnectReason::HubHandover` (SRV-30), appended: the ww hub hands over to a newer one and its clients reconnect;
  an older reader gets `Newer(6)`. Exhaustive matches need the arm.
- `WireWeaverAsyncApiBackend::process_bytes` takes `out: &mut EventWriter<'_, impl MessageSink>` and
  `medium: Self::Medium` instead of `sink: &mut impl MessageSink`, `WireWeaverApiBackend::process_bytes` takes
  `out: &mut impl BlockingEventOut` and `medium`. Both traits have a `type Medium: Copy` (`()` unless the server is
  generated with `medium = ".."`). Forward both to the generated `process_request_bytes(data, scratch, out, medium)`,
  for a `use_async = false` server on an async event loop through `out.queued(|q| ..).await`.
- `defmt-extended` and `tracing-extended` features removed together with the ones in `shrink_wrap`; drop them from
  your `Cargo.toml`. `wire_weaver` no longer depends on `tracing`.

### Features

- `ValidIndices` and `ValidIndicesOwned` are `PartialEq`.
- `call::ErrorKind::BadIndex` and `CallError::BadIndex`: no element at that index of a resource array, the wire's `BadIndex` (CLT-58).
- `forward::until_error_map`: a stream's items until its first error, each mapped into the wire's form (CLT-58).
- `call::LocalBoxFuture`, `call::LocalItemStream` and `call::local_item_stream`: the types of a local trait without `Send` (SRV-73).
- `forward::until_error` takes any `Unpin` stream of results, `Send` or not (SRV-73).
- `Failure` and `wire_weaver::forward` turn a local-trait call into a handler's answer: `Denied`, `Internal` and the other kinds reach the client (SRV-49).
- `TraceContext`, `TraceId`, `SpanId` and `TraceFlags` derive shrink_wrap (SRV-47), `sized`: a trace context is its 25 bytes on the wire, for `ww_client_server::RequestContext`.
- `WireWeaverSharedApiBackend` (SRV-65): `is_shared(data)` and `process_shared_bytes(&self, origin, ..)` for a host runtime that runs shared requests side by side.
- `DisconnectReason::Shutdown` (SRV-12), appended: a server that shuts down says so; an older reader gets `Newer(7)`.
- `Error<'i, E>` and `api_error!` re-exported from `ww_api`, and `IntoOutput<'i, T>` (STD-16): what a handler of an item declared without a `Result` returns, `T` or `Result<T, CommonError>`; the dispatcher takes either.
- `call::CallError::Common(CommonErrorOwned)` and `call::ErrorKind::Common` (STD-16): a common error the callee answered with. `CallError::kind()` folds `Busy` into `Overloaded`, `Timeout` into `DeadlineExceeded` and `Unsupported` into `Unimplemented` (`ErrorKind::of_common`), the rest is `Common`; `CallError::common()`, `Error::common(e)` and `Error::common_error()` carry the error itself. Exhaustive matches on `CallError` and `ErrorKind` (both `#[non_exhaustive]`) need the arm.
- `EventOut::send_reply_bytes` / `BlockingEventOut::send_reply_bytes_blocking` (CLT-55): send a serialized reply as is. `EventWriter` hands it to the sink without copying, the default copies it through `send_reply_with`. Generated `no_alloc = false` servers send replies longer than the scratch buffer with it.
- `CallContext` (SRV-48): who asked and under which terms, one `no_std`, `Copy` value per call: `seq`, `priority`, `peer: Peer` (`Local`, `Unix { uid, gid, pid }`, `Key(PeerKey)`, `Addr(SocketAddr)`, `Unknown`; `Uid`, `Gid`, `Pid`, `PeerKey` newtypes), `trace: Option<TraceContext>` (W3C: `TraceId`, `SpanId`, `TraceFlags`), `deadline: Option<Millis<u32>>`, `connection: ConnectionId`. `CallContext::local()` is what an in-process caller passes, `CallContext::new(seq)` a request from a peer the transport doesn't name. `Context` holds one: `cx.call()`, `Context::with_call(call, medium, out)`; `seq()`, `priority()`, `with_priority` and `reply_to()` read it as before.
- `wire_weaver::call` (feature `std`, SRV-48): `Error` (an `ErrorKind`: `Unimplemented`, `Denied`, `Unavailable`, `DeadlineExceeded`, `Cancelled`, `Overloaded`, `MessageTooBig(MessageTooBig)`, `Internal`, and its cause), `CallError<E>` (`Api(E)` and one variant per kind). `MessageTooBig` (CLT-55) carries which message was over the link's limit (`MessageKind::Request` or `Reply`), its length when known and the limit, as `Bytes<u32>`; `Error::too_big()` reads it, `Error::message_too_big(..)` makes one. With `std`, `wire_weaver` turns on `exact_units`' `information` group (`Bytes`, a type alias), `ItemStream<T>`, `item_stream`, `BoxFuture`: the errors and streams of an API's local trait (CLT-57), so an API crate names them without `wire_weaver_client`.
- `Priority` (CLT-50): a request's priority, 0..=15, `NORMAL` (4) by default, `is_urgent()` from `URGENT` (8) up, `nibble()` / `from_nibble()` for the wire. `Context::priority()` gives a handler the request's.
- `wire_weaver::handler` (`sync`, `r#async`, `SyncReturn`, `AsyncReturn`; hidden, for generated code): the checks around handler calls of SRV-21 `handler_model`, so a handler written as `fn` where `async fn` is expected (or the other way round) is a compile error that says so.
- Observed properties (SRV-18): `property!(ro+observe ..)` / `rw+observe` are observable by hosts with `Observe`
  requests; servers generated by `ww_codegen!` keep an `ObserveState` and send `PropertyUpdate`s from the new
  `poll_properties`, see `docs/api/properties.md#observing-changes`. `stream_data_ser().<property>_send` is superseded
  by it and stays until the host side (CLT-28) is there.
- `api_doc` module with `Property<T, E>`, `Stream<T>` and `Sink<T>` markers, return types of the rustdoc-only trait
  that `#[ww_trait]` generates (DOC-6), with a table of how each resource shows up.
- `wire_weaver::ww_error` and `prelude::{CommonError, CommonErrorOwned, HasCommon}` (STD-16): errors every API can
  return, without a dependency of its own (`docs/std_library/ww_error.md`).
- `Context<'_, O, M = ()>`, passed to every server handler: request `seq()`, `medium()` the request came from,
  `reply_to()` (`ReplyTo { medium, seq }`) to answer a deferred call later, and it sends events (stream updates,
  property updates, deferred replies) through `EventOut` (async) / `BlockingEventOut` (sync).
- `EventOut::send_with()` / `send_event()` and `BlockingEventOut::send_with_blocking()` / `send_event_blocking()`
  serialize an event into a scratch buffer and send it, `SendError` tells why it failed.
- `EventWriter { sink, scratch }` implements both for a `MessageSink` / `BlockingMessageSink` (new sync variant of
  `MessageSink`). `EventWriter::queued()` runs sync code that sends events from async code: they are queued in the
  scratch buffer (`EventQueue`) and sent after it returns.
- `api_id` module: `ww:<crate>@<version> h=<hash>[ l=<label>]` identity string for USB interface descriptors, so
  hosts can identify a device without opening it. `api_id_string!` builds it at compile time, `with_label()` appends
  a runtime user label within the 126-character USB string limit, `parse()` reads it back (all `no_std`, no alloc).
- `From<Unimplemented>` for `RpcResult`, `SetResult` and `GetResult` instead of `Into`, the `Into` direction still works.

### Documentation

- New logo in the README: a red/black twisted pair (the differential pair) over the wordmark, light and dark
- Logo wordmark reads `WireWeaver` (JetBrains Mono Bold as outlines, no font needed), the copper ends come out of a
  flat insulation cut; the logos are generated by `docs/assets/src/logos.py` (`just logos`), the old ones are kept as
  `docs/assets/wire_weaver_logo_snake*.svg`
- Docs: product names written WireWeaver and ShrinkWrap in prose

## [0.4.0] - 07 Jan 2026

### Features

* Re-export:
    * shrink_wrap
    * wire_weaver_derive
    * ww_version
