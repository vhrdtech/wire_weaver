## Unreleased

### Features

- `DynResource::child` finds a renamed resource by its oldest name (CLT-137).
- Feature `byte_stream` builds for `wasm32-unknown-unknown`: `ClientConfig::stream` connects a browser page (CLT-56).
- `BusDiscovery::expect_allocation` reserves an id for a board until the board is heard on it (CBUS-27).
- `BusDiscovery::hosts` and `allocates` tell of other hosts and who hands out node ids (CBUS-27).
- `CanBusConfig::host_id` sets the number that decides between equal hosts, random by default (CBUS-27).
- `hub::serving` marks this process as the user's hub, for programs that serve one without `ww_hub` (CBUS-22).
- `Observer::refusals` and `DynObserver::refusals` give the properties the device refused to observe, by name (EVO-118).
- `observe::LevelConfig` has `names`, empty by default (EVO-118).
- `hub::replace_running_older` replaces an older running hub on request, starting none (SRV-30).
- `ClientConfig::hub_mode` says which hub mode `connect()` takes (SRV-32).

### Fixes

- A request lost on its way from the hub to a CAN node holds others back for 2 s, not 10 minutes (TR-37).
- Starting a hub appends to `hub.log` instead of clearing it (SRV-13).
- An observer dropped after its link ended no longer warns of a full command queue (CLT-28).
- A stream, credit sink or observer opened by a global trait path waits for the absolute one and gets its events (CLT-23).
- Feature `uart` builds without `ws` again; 0.32.2 left `tokio-util` out (TR-7).
- A starting host sends nothing until its node id is settled, so it ends no other host's connection (CBUS-27).
- The allocator's table takes an id given by `set_node_id` only once the board has it (CBUS-27).
- A discovery that joins a running host is told older host events first, never last (CBUS-27).
- A client connects when a late older hello restarts the device's session: it greets again, five times at most (CLT-124).
- Ending an old arming never ends a new one of the same level that another thread takes meanwhile (SRV-122).
- Connections made in the hub's own process go through that hub, so its CAN adapters are shared (CBUS-22).
- A program waits up to 15 s for the hub to open a CAN bus, instead of opening it itself after 1 s (CBUS-22).
- While a CAN adapter restarts, the hub no longer opens it past itself, which could keep it from other programs (CBUS-22).
- After a reconnect to a changed API, requests wait until it is learned, and those that no longer fit fail (CLT-81).
- A stream or credit sink whose reopen loses the link waits for the next reconnect instead of ending (CLT-23).
- `connect_keep_trying()` always starts to connect; on a multi-threaded runtime it could stay at `Connecting` for ever (CLT-75).
- A hub link that goes while `connect()` learns the device is reconnected, and the API's data is asked for again (CLT-40).
- A link that closes while a mount view learns its API or resumes streams logs no warning any more (SRV-129).
- A mount view whose link went during the download learns the API's introspection data after the reconnect (SRV-129).
- A client whose property is `+observe` uses an older device where it is not: reads and writes work (EVO-118).
- Observing only properties the device doesn't observe fails with `Error::Unsupported` naming them, instead of waiting forever (EVO-118).
- A kept observer ends after a reconnect onto a device that observes none of its properties (EVO-118).

### Breaking

- `set_node_id`, `set_bit_rate` and `keep_bit_rate` wait for the board and return a `BoardError`, was a `String` (CBUS-27).
- `set_bit_rate` and `keep_bit_rate` fail through the ww hub before sending: open the bus with `WW_HUB=off` (CBUS-27).
- `BusDiscovery::set_bit_rate` is a trial of 4 s: call the new `keep_bit_rate` after it (CBUS-25, EVO-121).
- `DiscoveryEvent` gains events about other hosts and the own node id; `Heard` gains `hosts` and `moved` (CBUS-27).
- `CanBus::own` can change: another host or a board may have the node id, and open connections end then (CBUS-27).
- `prepare_hold`, `Hold`, `PreparedHold` and `DynResource::held_write` are gone: arm the level with `prepare_arm` (SRV-118).
- `Error::HoldLost` is gone: match `Error::ArmingLost`, whose `why()` is an `ArmingLoss` (SRV-118).
- `LevelLost`, `Loss`, `HoldLost` and `HoldLoss` are gone: `ArmingLost` and `ArmingLoss` replace them (SRV-118).
- `adopt::LinkResidualOwned` has a field `streams_in_slots`: set it to `vec![]` where you build one (SRV-129).
- `Error` has the variants `MountChanged`, `NeedsMountView` and `StagedLost`: add them where you match every variant (SRV-129).
- `internal::Command::Forward` has a `check`, asked when the request goes out: add `check: None` (SRV-118).
- The tag of `internal::Command::Forward` is a `ForwardTag`: `Some(n)` is `Answered(n)`, a request without an answer `Unanswered(n)` (SRV-118).
- `BusTime::is_leader` and `leader` were `is_master` and `master` (STD-51).
- `internal::ForwardSink::forward` returns `Result<(), Overrun>`: an `Err` ends the link (SRV-113).
- `Error` has a variant `DeviceOverrun(Overrun)`: add it where you match every variant (CLT-126).
- `ApiInfo` has a `board` field, from a USB device's API id or the hub: add it where you build one (SRV-112).
- The event loop takes answers on Data2 only, and ignores what other hosts send; older devices are refused (EVO-113).
- `DiscoveryEvent` gains `PublishMissed` and `PublishResumed` (CBUS-10).
- `BusTime::start_with` takes a `BusTimeConfig`, with the period and the host's `Leadership` (STD-51).
- `PathOp::Write` answers a typed refusal as `Ok` with `Result<(), E>` bytes: check `PathAnswer::into_written`, not only `Err` (CLT-114).
- `CanOpener::new` takes a third argument, a `ListFn` naming its adapters; `can::bus_names` and `BusNameKind` are gone (TR-42).
- `CanBus::open_named` and connecting fail with `can::UnknownBus` when the name opens nothing: closest name, list of buses (TR-42).
- `clock_sync` fits with `ww_clock_fit`: `rate_ppb` is an `i32` field and `slope` is gone (CBUS-5).
- `Fit::error()` returns `Micros<u32>` and `Fit::rate_bound_ppb` takes `Nanos<u64>`; `EstimatorConfig` has `keep_percent` (CBUS-5).
- `im_promise` comes from its default branch: a crate naming it drops `branch = "next"` (CLT-101).
- `BusDiscovery::set_node_id` fixes the id; `Heard` gains `silent`, `DiscoveryEvent` gains `Silent` (CBUS-17).
- `can::discovery::Heard` gains `closed`: why the bus closed while `listen` heard it (CBUS-4).
- `BusDiscovery::switch_bit_rate` has no `wait`, and returns a `SwitchOutcome` (CBUS-16).
- `CanInterface::bit_rates` and `CanBus::bit_rates` replace `sets_bit_rates`: `None` when the interface can't switch (CBUS-16).
- `can::gs_usb::ParseNameError` is `can::ParseNameError`, the error of `can::AdapterName` (TR-38).
- `BusDiscovery::switch_bit_rate` switches the host's interface at `t`, and refuses one that can't (SocketCAN) before sending (CBUS-15).
- `done_tx` of `Command::SendMessage` and `OpenStream` takes `sender.into()` (API-66).
- USB identity is `ww_usb_id`'s, re-exported: `DeviceInfo::usb` is an `Option<UsbDevice>` (`UsbLocation` is gone, `path()` is `usb.path`'s text), `usb_vid_pid(vid, pid)` is `usb_id(UsbId::new(vid, pid))`, `usb_port_chain(bus, ports)` is `usb_path(UsbPath)`, `follow::usb_id(vid, pids)` is `follow::usb_match(UsbMatch)`, `holder_of_usb_device` takes a `&UsbDevice` and `holders::DeviceRef::Usb` a `device` (STD-139).
- A USB device without a serial number is keyed `usb:<vid>:<pid>@<bus>-<ports>` by the hub, the lock files and `DeviceList`, not `usb:<vid>:<pid>:` (or `::@<bus>-<ports>` in a list): two such boards no longer share one key and lock (STD-139).
- Promises are `im_promise::Promise`s on the connection's runtime: `Commander::set_promise_runtime` sets it; `sync_poll` and `PromiseState` are gone (CLT-101).
- `Promise::take()` gives `Option<Result<T, Failure<E>>>`, `peek_error()` a `Failure<E>`; `Failure::error()` reaches the item's error (CLT-101).

- `ConnectionState::Connected` has a `route: Route` field, `Direct` or `Hub` (CLT-97).
- `ApiInfo` has a `short_name` field, from a USB device's API id; `From<&ApiId>` builds it (API-81).
- The `hub` feature is on by default: `connect()` goes through a hub holding the device, unless `WW_HUB=off` or `HubMode::Direct` (CLT-39).
- A generated client takes only a USB device of its API: one reporting another API no longer matches by VID:PID (CLT-94).
- Items of `multi_read`, `multi_call`, `multi_write` and their `CallPath::output` are `Result<T, Error>`, not `ErrorOwned` (CLT-93).
- A common error arrives as `Error::Common` and `CallError::Common(CommonReply)`, not `RemoteError`; `ClientLine` has a `detail` field (API-80).
- `common()` gives `RawCommonErrorOwned`; `typed::<D>()` decodes a typed detail (SRV-98).
- Device bundles are `.swb` files found through the resolver (INT-22); `load_by_hash` takes a `&Resolver`, old `.ron` cache files are ignored.
- `StreamEvent::Resumed` carries a `Session` with where the runs start; `ended` moved into `session.ended` (CLT-77).
- The snapshot fetch is the `snapshot_fetch` feature, off by default: enable it to fetch from crates.io or a repository (EVO-80).
- `follow::rp2_update`, `stm32_dfu_update`, their `_with` forms, `Timeouts`, `open_retrying`, `rp2350_serial`, `stm32_serial`, `back_in_bootsel` and `back_in_stm32_dfu` moved to ww_stdlib's `ww_boot_rom`; the `ww_picoboot` and `ww_stm32_dfu` re-exports and the `picoboot` and `stm32_dfu` features are gone (CLT-21).
- `follow::Follow::back` and `left` take a matcher on `DeviceInfo` (`follow::usb_id(vid, pids)`, `follow::is_wire_weaver`), and `back` returns the `DeviceInfo`; `follow::Found` is gone (CLT-21).
- The `quantity` module moved to the new crate `ww_quantity`: depend on it and write `ww_quantity::DynQuantity` for `wire_weaver_client::quantity::DynQuantity` (CLT-31).
- `tap::decode`, `tap::stats`, `tap::Decoder` and the other decoder types moved to `ww_tap_decoder` (vhrdtech/ww_tools); `tap` keeps `Tap` and `TapSource` (TR-14).
- The `ww_tape` and `ww_tape_fs` re-exports are removed: depend on them directly.
- `tap` no longer re-exports `Recorder`, `RecorderConfig`, `RecorderLink`, `Subscription`, `Chunk` and `Layers`, and `TapSource` has no `From<Recorder>`: give `TapSource::new` a `Tap` (TOOL-14).

### Added

- A `Commander` takes `PathOp::in_mount` for a slot inside its device, through a view it keeps for later requests (SRV-129).
- Requests of a mount view name the API they were built for; after a module change they fail with `Error::MountChanged` (SRV-129).
- A raw path into a slot that needs a view fails with `Error::NeedsMountView`, naming that slot (SRV-129).
- A commit in a mount view fails with `Error::StagedLost`, naming the values, when a reload lost some (SRV-129).
- A resource found by `DynResource::walk_mounted` fails with `Error::MountChanged` once another API is mounted: walk again (SRV-129).
- A mount view through a `ww` hub older than its slot's API tags is refused with the way out (SRV-129).
- A mount view opens its streams again when its slot counts a reload that never left it empty (SRV-129).
- A live handover keeps streams in mount slots; an older hub of the same minor refuses, and the device is released (SRV-129).
- A live handover without such streams works between older and newer builds of one minor, in both directions (SRV-129).
- `ClientConfig::peer_timeout` sets how long a device may be silent, or turns that limit off (CLT-123).
- `DynResource::stream_with` opens a plain stream function with arguments and gives its result (CLT-23).
- `DynResource::property_error` decodes an API's own error from a refused property read or write (TOOL-27).
- `Observer::is_ended` and `DynObserver::is_ended`: whether the connection is gone (TOOL-27).
- `DynClient::sharing` makes a dynamic client of an open connection, a generated client's say (TOOL-48).
- `in_process::RawHost`: the host's end of an in-process device, to serve it over another transport (CLT-121).
- The client runs in a browser page (wasm32) over the page's own WebSocket, feature `ws` (CLT-56).
- `observe::Instant`: std's `Instant` on a PC, `web_time`'s in a browser page (CLT-56).
- Requests that wait for the transport or a free seq go out by priority, one priority in order (CLT-52).
- Requests in flight to a CAN node stay within the frames it has room for, `DeviceInfo::rx_frames` (TR-37).
- A waiting request times out, goes with its caller, and is refused behind 1024 others: `Error::TooManyWaiting` (TR-37).
- A dropped caller's request keeps its room at a CAN node until its answer or its timeout (TR-37).
- `can::ChorusPort::send_tracked`: its `SendTicket` tells when the interface has the last frame, or the bus closed (CBUS-7).
- `can::bulk::BulkTransfer`: a paced transfer to a group or all nodes, a verdict per node (CBUS-7).
- `can::budget`: the load of a CAN bus from its bus API and message rates; `can::parse_bit_rates` (CBUS-9).
- `can::frame_time`: `worst_case` and `typical` time of a CAN or CAN FD frame at a bus's bit rates (CBUS-9).
- `can::discovery::listen`, `DiscoveryConfig::listen_only`, `CanBus::open_named`, `product_by_hash`: a bus's nodes, heard or roll-called.
- `can::discovery::node_info`, `BusDiscovery::read_info`: one node's info, asked of it alone.
- `can::bus_names` lists the bus names this program opens; `can::FIRST_NODE` and `LAST_NODE` re-exported (TR-6).
- `can::RxQueue`: the bounded, cancel-safe receive queue of gs_usb, for interfaces other crates write (TR-38).
- `can::BitRate`, the bit rate of `BusBitRates`; `gs_usb::BitRate` is the same type (TR-38).
- `can::AdapterName`: the `PREFIX[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]` bus name of gs_usb, shared with other adapters (TR-38).
- `can::CanOpener`: crates register CAN interfaces by bus-name prefix with `inventory`, opened on connect (TR-38).
- `CanInterface::set_bit_rates`, `CanBus::set_bit_rates`: gs_usb switches its bit rates while open (CBUS-15).
- `DiscoveryConfig::clock` takes a `SharedClock`, UTC or tokio's clock from a given time, for bus-wide switches (CBUS-15).
- `CanBus::chorus` gives a `ChorusPort`: Data1 messages from any source, anonymous ones included, and sends to any destination (CBUS-2).
- `can::discovery::BusDiscovery`: a CAN bus's roster, the allocator role, node conflicts and bus-wide bit-rate switches (CBUS-2).
- `in_process::UdpAddr` is a `ww_device::SessionKey`: a simulated UDP device serves several hosts (TR-28).
- `Commander::prepare_commit` and `DynResource::commit` apply staged properties; `PreparedWrite::send` returns a `PendingWrite` (API-66).
- `.at(t)` on calls, reads, writes and `Commander` runs them at a shared time; `queued()` says whether one waits (API-66).
- A queued timed request keeps its answer open: the timeout runs from the time it runs at (API-66).
- Reads and property writes as promises are tried again after a timeout or a busy device; `*_promise_as(spec)` sets retry, timeout and backoff (CLT-101).
- `Introspect::download_promise` reports the bytes received as its progress (CLT-101).

### Changed

- `BusTime` sends the bus's time sync at priority 6, was 7; nodes take it at any level (CBUS-5).
- `CanBus` reassembles each source's messages itself and routes them by kind; event loops get whole messages (CBUS-2).
- **Breaking:** `Unpack::unpack` returns `Result<_, StreamError>`, not `ShrinkWrapError`; implementations and callers handle `StreamError` (CLT-89).

### Fixes

- With `WW_HUB=off`, `hub::Exclusive::take` and `hub::Lend::take` answer `None` without asking the hub (SRV-32).
- Under load, tokio's paused clock no longer runs ahead of a client with work: calls timed out or failed (CLT-50).
- Credit sinks and reliable streams time `Query` and `Ack` by tokio's clock, which a paused test clock moves (CLT-23, API-34).
- `link_setup_timeout` also limits how long a local socket and the ww hub may take to answer (CLT-30).
- A connect asks the device for its API before scanning all of `CARGO_HOME` or fetching (INT-22).
- Docs a device sends none of are searched in the background and used from the next connect (INT-22).
- `ClientConfig::matches` refuses every other device when the config names a hub key (TOOL-50).
- A program that ends while a connection is being set up no longer prints a panic or "rx task panicked" (CLT-104).
- A `DynResource` of a mounted API used with the device's own `Commander` is an error, nothing is sent (SRV-129).
- A request naming an absent API of an inner slot no longer drops the view that other requests share (SRV-129).
- A mount view of a slot found through a trait client works: it failed on the slot's absolute path (CLT-84).
- After a failed commit and a reload of the module, the next commit names the staged values that were lost (SRV-129).
- A commit under way while its module is loaded again fails with `Error::StagedLost`; a slot applies none of it (SRV-129).
- A commit in a view inside another view names the values lost with a reload of the outer module (SRV-129).
- Observing the root level of a mounted API goes on when the client reads the introspection data of that API (SRV-129).
- Past 256 staged values in a mount view, a commit of one level also tells of lost ones (SRV-129).
- A staged write that the module refused no longer hides that a reload lost the value written before (SRV-129).
- After a reconnect, a commit in a mount slot fails with `Error::StagedLost`: the device may have restarted (SRV-129).
- An observed level shared by two views of a mount slot goes on when the first view is dropped (SRV-129).
- A mount view forgets keys and `const` values as soon as its slot announces a reload of the same API (SRV-129).
- Global trait paths stay those of the API in use when another one was learned and refused (SRV-129).
- A mount view made through another mount view works, and goes on when the outer module is replaced (SRV-129).
- Observing a mount slot's `presence` ends when the API around it loses the slot (SRV-129).
- An observe request that can't be built returns its error, it no longer blocks the caller for good (SRV-129).
- `disarm` and `Hold::end` of a lost level send nothing and fail with the loss (SRV-122).
- `alive` counts answers slower than a quarter of the time; after a known loss it ends the level (SRV-122).
- Programs connected with `connect_blocking()` through the ww hub take the claim with a hold or an arming (SRV-122).
- Recordings show no arming id in a call that names a trait around `Arming` by its global id (SRV-122).
- A recording leaves out the arguments of calls to unknown mounts once a connection names over 4096 (SRV-122).
- Introspection downloads that overlap each get a whole answer; the later one could fail or find none (CLT-84).
- A `MountView` keeps the newest API after quick reloads: `learn()` and its follower take turns (CLT-84).
- A host on CAN loses no message whose count came round after frames to other nodes (TR-57).
- After a crash of the hub a client no longer waits up to 15 s for it before it starts a new one (CLT-40).
- A bus budget counts a schedule's publications without a rate, and once with one (CBUS-23).
- A long answer over a slow byte stream no longer ends the connection after 10 s (SRV-120).
- CAN: the first answer of a node that was reset is no longer dropped when its frame count matches (TR-6).
- Small events waiting in a reliable stream take two bytes besides their data, and memory is limited too (CLT-133).
- `in_process::TokioClock` no longer waits for the next millisecond when the moment asked for has passed (SRV-117).
- A device that floods sideband, introspection data, a reliable stream or loopback answers loses the link with `Error::DeviceOverrun` (CLT-126).
- Data, updates and items without bytes count against a queue's bound, and are dropped and counted (CLT-126).
- Loopback answers no test waits for are ignored, repeated `Queued`, `Query` and `Close` don't pile up (CLT-126).
- A device refused for what it speaks fails connect with `Incompatible..` or `UnknownPeerFormat`, not `ConnectFailed`; `Error::is_incompatible` tells (CLT-122).
- The link setup timeout covers the wait for a device to get ready: without a peer timeout it hung (CLT-124).
- `can::discovery::listen` keeps what it hears right after the start: `BusDiscovery::start_with_events` (CBUS-4).
- A newer device's definitions without a snapshot on the host are unknown, not missing: calls under them are sent (CLT-116).
- One warning per connection names every definition not found, with its crate and version (CLT-116).
- A type not found from another revision of a `w0` crate is refused: its bytes may have changed (CLT-116).
- The API comparison uses the connection's resolver only, never the process-wide one, which can fetch (CLT-116).
- Dropping a client on a current-thread runtime no longer blocks it for 50 ms, as it did since CLT-104 (CLT-115).
- A connection to a CAN node goes through a running hub, so it works while the hub has the bus (CBUS-22).
- The `socketcan` feature builds on musl targets again.
- In-process link setup waits 5 s for the device instead of 250 ms: a loaded PC no longer fails it.
- A SocketCAN interface that refuses its new and its old bit rates closes the bus instead of leaving it deaf (TR-39).
- `CanBus::bit_rates` is right after a `set_bit_rates` whose future was dropped (TR-39).
- A connection to a CAN node that is refused records no session on the link tap (TR-36).
- A `Cancel` goes out at its request's priority, so it never overtakes the request (CLT-52).
- A loopback test and a request both made during link setup no longer hang the event loop (CLT-52).
- `ww bus budget`'s sizes of fixed types with padding inside are exact (P2401#22dec-2059).
- `BusRequest::collect` returns at once when no online node has the role or is in the group (CBUS-4).
- A sync of a `BusClient` that isn't sent uses no number, so nodes count no missed sync for it (CBUS-4).
- `BusDiscovery` starts its request ids at random: hosts with one node id take no answer of each other (CBUS-2).
- CAN bus names with a data bit rate below the nominal one, such as `gs_usb@1M/500k`, are refused (TR-38).
- Two views of one mount slot no longer replace each other's subscription to a level (CLT-111).
- A connection held twice its message limit, 33 MB at 16 MiB; its buffers now follow the messages (CLT-109).
- A device API cached with docs is cached without them too, so `product_by_hash` names such CAN nodes.
- A `CanBus` dropped unclosed closes its interface; `can::close_all` awaits those closes (TEST-48).
- A `hub_device` tunnel asks a direct holder to hand over, as `connect()` does; a hub's busy answer names the holder.
- Resent hellos and their answers log at debug level; one warning names a device a second late (CLT-106).
- `connect()`, reconnects, `MountSlot::view_for` and global trait paths read snapshots on the blocking pool, not the runtime's threads (CLT-104).
- `ApiCompat`'s tests resolve through the workspace lock, not a host-wide `CARGO_HOME` scan: seconds faster (TEST-44).
- A hub link lost right after `connect()` is reconnected, also when the keeper sees the loop's exit first (CLT-40).
- The host drops Data1 and Data2 messages with a rate-limited warning instead of feeding them to the `ww_client_server` dispatcher.
- A USB path filter's bus of digits compares as a number: `ww --usb-path 3-1.2` finds a board on Linux bus `003` (STD-139).
- A connect whose medium closes at once fails with the read error instead of never returning (CLT-30).
- `connect()` in `HubMode::Auto` tells that the hub holds a device from its lock file, without a connection to the hub: about 11 ms less per connect through it (CLT-100).
- Disconnecting no longer waits a fixed 3 ms after the last frame: closing the medium waits until it went out (CLT-100).
- A `Commander` dropped after its own `disconnect()` no longer sends a second disconnect and waits about 1 ms for it (CLT-100).
- A generated client's own introspection data loads on a thread while `connect()` scans, routes and links, not before: about 1.4 ms less per connect; malformed data now fails the connect at the learn step, not at validation (CLT-100).
- `move_to_hub()` and `move_to_direct()` return once the `RouteChanged` event is sent, not just before it (CLT-97).
- The "another revision" warning compares the device with the client's own API, not with the snapshots on this machine (EVO-9).
- `Error::AmbiguousDeviceChoice` lists each device once in the order found: serial, label, API and version, USB path (CLT-94).
- `PreparedDisconnect::asynch` (`Commander::disconnect().asynch()`) waits for the clock steering task to end, so a runtime dropped right after no longer panics in a worker (CLT-46).
- A stream's or sink's `close` and other sidebands queued on the device behind a long call are no longer cancelled (SRV-47).
- The dynamic client and Python resume a reliable stream whose function returns a `Result`: it no longer ends as closed (API-31).
- TCP, command and stream connects wait the config's `link_setup_timeout` for the preamble answer, not 2 s (TR-19).
- `quantity::parse_quantity_in` reads what `DynQuantity` writes: a ratio's `%`, `‰`, `ppm` and `ppb`, a `Fixed` scale without a symbol as its factor (`3·2⁻¹⁵ V`) and `Pow10`, `Pow2` and `FullScale` prefixes (`12345·10⁻⁴ s`).
- Builds without `usb` (Android): `nusb` is optional under `usb`; `holder_of_usb_device` needs `usb` or `rtt`.
- Android gets the client kind and host name from `/proc`, as Linux does.
- A disconnect while a medium opens, or dropping a keep-trying client mid-attempt, stops the attempt at once (CLT-75).
- The tap `Decoder` finds a record's link and the tap clock by the track definitions, not by numbers (ww_tape READ-5).
- Builds outside this workspace again: tokio's `rt-multi-thread`, needed by `block_in_place` on `Commander` drop, is on.

### Documentation

- A README, crate-level docs, a comment on every cargo feature, and a fixed broken doc link in the `in_process` module docs.

### Features

- `Commander` and `MountView` answer `PathOp::Introspect`: the API in a mount slot, by its path (SRV-130).
- `Commander` and `MountView` in a local slot refuse requests built for another API with `slot::MountChanged` (SRV-129).
- Recordings leave out hold tokens and arming ids inside a mount slot too; a capture titles such requests `InMount` (SRV-129).
- `DynResource::arming` and `prepare_arm`: arm a level of an API known only at run time (SRV-122).
- `DynResource::can_arm`: whether programs arm a level, also where its API only names the trait (SRV-122).
- `PreparedArm::promise`: arm a level from an immediate mode UI (SRV-122).
- `declared_safe`: a level's declared safe values, as the bytes the device writes, or why they are not known (SRV-122).
- Programs connected with `connect_blocking()` or arming a mounted API tell the ww hub too (SRV-122).
- `arm`, `ping` and `disarm` at a shared time or in a multi request are refused before they are sent (SRV-122).
- Recorded, traced and logged messages have zeros in place of an arming id; raw frames keep it (SRV-122).
- `Commander::note_arming`: name a level whose arming calls others send through this connection (SRV-122).
- `in_process::rtt_device` connects a test's simulated RTT rings through the real RTT transport (SRV-125).
- `expr::parse_value` takes a `Point` as `"25 °C"`, and `to_expr` prints it as `q!("25 °C")` (CLT-134).
- `DynResource::mount_slot` and `mounted_root` are public, for a program that keeps its `MountView`; `MountPresenceOwned` is re-exported (TOOL-49).
- `Commander::prepare_arm`, `PreparedArm`, `Armed`: arm a level through the trait `Arming`, with pings, claim and `disarm` (SRV-122).
- `ww_arming` is exported: the types a program disarms with and reads (SRV-122).
- Programs behind the ww hub tell it which levels they arm; an older hub gives one warning (SRV-122).
- A ping that another program's claim keeps out at the ww hub is no error while the level is armed (SRV-122).
- `Error::ArmingLost`: what later calls and writes to a lost level fail with, until the program arms it again (SRV-122).
- `HoldLost` is `LevelLost<HoldLoss>`, a type it shares with `ArmingLost`; nothing changes in its use (SRV-122).
- `PreparedHold::take` gives a `Hold`: fed by the client on request, kept over a reconnect, lost when dropped (SRV-118).
- Recorded, traced and logged messages show a hold's token as zeros; raw frames still hold it (SRV-118).
- `PreparedHold::without_claim` takes a hold without the claim of a level with `#[claim]` (SRV-118).
- The end of a hold never overtakes the program's own earlier calls and writes of a lower priority (SRV-118).
- `Error::HoldLost`: calls and writes on a level whose hold is lost fail, also ones that wait to be sent (SRV-118).
- `internal::hold_now`: the clock of the holds, which counts the time the PC slept (SRV-118).
- `Hold::feed_every`: how often a program gives its own signs of life; `stop_feeding` ends the client's (SRV-118).
- `Commander::prepare_hold` and `DynResource::prepare_hold` take, feed, end and describe a hold on a level (SRV-118).
- `Command::ForwardGone` drops the forwarded requests of a gone program that were not sent yet (SRV-118).
- `GapReason::DeviceOverrun` tells a program that its device flooded the host; `Overrun` gains `HubFlood` (SRV-113).
- `ClientConfig::uart_port` and `uart_stream` (feature `uart`): a device on a serial line, at a `BaudRate` (TR-7).
- `CanBus` works on a node that is also a server: messages of its peers' clients are left alone (EVO-113).
- `CanBus::open_shared` shares a CAN bus through the hub when one runs; `CanBus::over_hub` names the hub (CBUS-22).
- `BusDiscovery::set_role` changes at run time whether the host listens, reads infos or allocates (CBUS-22).
- `device_list::boards` joins the entries of one board on USB and CAN by serial number; new `Transport::Can`.
- A connection to a CAN node records its frames on the link tap, each with its identifier (TR-36).
- SocketCAN interfaces of CAN controllers switch their bit rates over rtnetlink, with `CAP_NET_ADMIN` (TR-39).
- `CanBus::check_bit_rates` and `CanInterface::check_bit_rates` tell whether a switch can work, changing nothing (TR-39).
- A CAN bus sends its waiting messages by priority; a one-frame urgent one passes a split message in progress (TR-35).
- `BusDiscovery::watch_liveliness`, `missed_publications`: online nodes that don't publish a role within its period (CBUS-10).
- `can::bus_client::BusClient` sends one request to a role, a group or a node of a CAN bus and collects every answer (CBUS-4).
- `BusDiscovery::info` gives a node's last node info, `BusDiscovery::bus` its bus (CBUS-4).
- `BusDiscovery::events` closes when the bus does, and `BusDiscovery::stop_reason` tells why (CBUS-4).
- `CanBus::closed` tells why a bus is closed, `None` while it works (CBUS-4).
- `Commander` and `MountView` observe properties by path, sharing the level's one subscription (CLT-111).
- `can::list_adapters` finds the CAN buses this PC can open, with name, state and bit rate, opening none (TR-42).
- `can::time::BusTime`: the host gives a CAN bus its time; `CanInterface::send_marked` and `take_tx_stamp` for interfaces with timestamps (CBUS-5).
- `BusDiscovery::silent` lists the boards that are silent because another one uses their fixed node id (CBUS-17).
- `expr::to_expr`: a value as a Rust expression `parse_value` reads back, quantities as `q!(3300 mV)`; `expr` re-exports `ww_quantity::expr` (CLT-103).
- `CanBus::close` and `can::close_all` await `CanInterface::close`, which puts the controller back as it was (TR-40).
- `can` feature: `CanBus`, `CanInterface` and `ClientConfig::can` reach one node of a CAN bus by node id (TR-6).
- `socketcan` feature: `SocketCan`, a CAN or CAN FD interface on Linux, frames in request order (`InFlight`) (TR-6).
- `gs_usb` feature: `GsUsb`, a candleLight or other gs_usb adapter over nusb, bit rates set, CAN FD (TR-6).
- `ClientConfig::can` opens the bus its name names when none is attached: `can0`, `gs_usb@500k` (TR-6).
- `CanBusConfig::format` runs a `CanBus` on CAN FD, packed frames of up to 64 bytes (TR-6).
- A repeat connect loads a learned API from `~/.wire_weaver/learned/`: about 1 ms instead of 16 ms (CLT-99).
- `Commander::move_to_direct()` takes a USB device's live link back from the hub on Linux, calls in flight answered (CLT-98).
- `UsbSimControl::wait_claims_waiting` waits until a number of claims wait for their answer (CLT-98).
- `ConnectionEvent::RouteChanged` tells when a live handover or reconnect moves the link to or from the hub (CLT-97).
- `Commander::move_to_hub()` hands a directly held device to the hub, live where possible, keeping the client; errors are `MoveError` (CLT-97).
- `Commander::move_to_direct()` takes a hub-held device into this program, `GapReason::MovedFromHub`; refused with `MoveError::InUse` (CLT-97).
- `hub::describe_client` names a hub client as `rePort pid 4711 (Gui)` (CLT-97).

- `device_list::DeviceList` lists every reachable device (hub, USB, probes, LAN, in-process) with reach and state; `watch()` streams changes (CLT-96).
- `device_list::DeviceList` entries name the device's short name, from the hub's entry or the USB API id (API-81).
- The `Commander` opens and resumes batched streams by path: each entry of a batch, a timed one as `Timed<T, Tm::Full>` (CLT-89).
- `ClientConfig::only(&DeviceInfo)` narrows a config to a device chosen from `AmbiguousDeviceChoice`; `choice_lines` shows the choices (CLT-94).
- `PreparedConnection::client_config()`: a program lists the devices its generated client would take (CLT-94).
- `connect_spans` has `SCAN`, `ROUTE` and `HANDSHAKE`: listing devices, asking the hub, link setup (CLT-79).
- Module `untrusted` (`escape`, `Untrusted`), moved from `ww_plugin`, which re-exports it: escapes device strings for a terminal (CLT-94).
- The dynamic client decodes a common error's detail with the device bundle's `detail` type: `DetailRenderer::from_bundle`, `CommonReply::decode_detail`, `DetailValue` (CLT-93).
- `DetailRenderer`, `ClientConfig::detail_renderer`: `Display` of a common error prints its typed detail's doc line (API-80).
- A device with introspection off is understood from a bundle found by hash in embedded sets, crates or the cache (INT-22).
- `Commander` and `MountView` implement `MountBackend`: they fill a local trait's mount slot (CLT-87).
- `Commander` by path writes sinks, plain or credit, from the items' bytes (CLT-90).
- `PositionedStream::into_item_stream`, `Stream::into_timed_item_stream` and `PositionedStream::opened`: streams as local trait items (CLT-77).
- `Observer::into_item_stream`; the generated client implements a local trait's `observe_<name>` (CLT-58).
- `Error::deny_reason`: the reason a server's hook refused the request; `call::Error` keeps it (SRV-94).
- `MountSlot::view` gives a `MountView`: requests into a mounted API, checked against its own learned introspection and hashes (CLT-84).
- A `MountView` follows its slot: `status()`, relearning on a new API hash, streams resumed after a link gap (CLT-84).
- `DynResource::walk_mounted` walks into mounted APIs (`hub.mute`, `ext.cast.mute`), returning `DynWalked` with its view (CLT-84).
- `MountSlot::view_for(&ClientLine)` and `MountView::client`: a generated client of the mounted API on a view (CLT-84).
- The dynamic client reads a mount slot's `presence`, also of an element of `mounts!` (SRV-76).
- `MountSlot` and `Commander::mount_slot`: a slot's `presence` and `api_path` (SRV-76).
- `ClientConfig::websocket_urls_from(UrlSource)`: URLs asked again at every connect and reconnect attempt (CLT-82).
- `discovery` (feature `dns_sd`): `ww_dns_sd`'s `Discovery` and `discovery::urls`, a server's URLs per attempt (CLT-82).
- `KeyStream::into_item_stream`: a `keys` stream as the item stream of a local trait, the key cache following it (CLT-58).
- Public for a tap decoder outside the crate: `envelope::request_variant`, `event_variant`, `inline_known`, `load_by_hash` and `tap::FRAMED_USB`, `FRAMED_USB_SEQ`, `FRAMED_UDP`, `STREAM_PLAIN` (TR-14).
- A reconnect onto another revision of the device's API on the same wire line learns the device again instead of refusing it (CLT-81).
- After such a reconnect, kept streams, sinks and observers resume only where their resource still holds; the rest end with a warning (CLT-81).
- A connect opens all `websocket_urls` / `in_process_paths` at once; the first to open wins, the rest race on if it fails (CLT-80).
- `Commander::retry_now()` and `TotalsSender::retry_now()` (`RetryNow`, CLT-75): hurry a reconnect, restart an attempt, or ping a running link.
- `Command::Ping` (CLT-75): a ping to the device now, while the link is up.
- The tap `Decoder` numbers links by their identity; `Decoder::link_identity` and `find_link` pick a device by its serial (TR-14).
- Re-exports `LocalBoxFuture`, `LocalItemStream` and `local_item_stream`; the client implements a local trait without `Send` too (SRV-73).
- Request contexts (SRV-47), only to a device that announced it reads them (`DeviceApiInfo::request_context`): calls, reads and writes carry their timeout as the deadline, and `with_call_context` adds `cx.trace` (not on a stream open). A request that times out, or a `call()` whose future is dropped, is cancelled on the device with `RequestKind::Cancel`; the dropped call at once, the rest at their timeout.
- Link setup sends `ww_client_server::WIRE_VERSION` as `host_model_wire` (SRV-47); `DeviceApiInfo::request_context` says whether the device reads request contexts and `Cancel` (a new public field: struct literals add it).
- The request explainer shows a request's `context` (SRV-47) and names `RequestKind::Cancel`; the error kinds `Denied`, `DeadlineExceeded`, `Cancelled` and `Internal` map to the `CallErrorKind` of the same name.
- `TotalsSender<T>` (API-70): adds changes from any thread, sends the latest running totals over a plain sink, a session per connect.
- `ClientConfig::service(name)` asks a byte-stream server (TCP, command, stream, local socket) for one of its APIs (TR-19); `no_byte_stream`.
- Byte-stream clients (TR-19, feature `byte_stream`): `ClientConfig::tcp`, `command` (a spawned command's stdio, e.g. ssh), `stream` with a `StreamOpener`.
- `local_socket::device` answers an unknown preamble target `UnknownTarget` and a named service `UnknownService` (TR-19); its halves are futures-io.
- `local_socket::device::answer_preamble` and `PREAMBLE_TIMEOUT` (SRV-12): a server answers a local-socket client's preamble itself.
- A device's `ErrorKind::Overloaded` (SRV-12) is `call::ErrorKind::Overloaded`, as a common `Busy` is.
- `connect_spans` (CLT-79): a connect opens a debug `tracing` span per step (validate, select, link, open, learn, introspect), so a subscriber sees where its time goes.
- `in_process::listener(path, max_message_len)` (SRV-12): every host connecting to the path is a connection of its own, from `Listener::accept`.
- `wire_weaver_client::ww_tape_fs`: ww_tape's file layer (file sink, piece files, lock, writers opened by path), re-exported.
- `PreparedConnection::connect_keep_trying()` (CLT-75): the client at once, connecting in the background and again whenever the link goes; streams and observers resume.
- `ClientConfig::keep_trying(KeepTrying)` with `Backoff` (CLT-75): the wait between attempts and the give-up time of a keep-trying connection.
- `ClientConfig::websocket_urls` and `in_process_paths` (CLT-75): several addresses, tried in order by each connect until one answers.
- `ConnectionEvent::Connecting` / `Connected` and `Commander::connection_state()` (`ConnectionState`): where a connection is (CLT-75).
- `ForwardSink::sent(tag, seq)` (SRV-64): the device seq a forwarded request goes out with, as it goes out, whether or not it is ever answered; a no-op unless overridden.
- A link's tap that panics (or whose making panics) is dropped; the link goes on and `TapSource::on_lost` hears of it (SRV-64).
- `Command::SetTap { tap }` (SRV-64): a running link is reported to a new tap, or to none; the new tap first gets the link's newest session and, once set up, `LinkReady`. Before `Connect` it replaces the connect's tap.
- `tap::Decoder::record`, `session` and `gap`: the decoder takes a link's records one by one; `feed(&Block)` feeds them (TR-14).
- `cache_introspection(resolver, ww_self_bytes, hash)` (EVO-80): puts a device's introspection data (its `api_impl::WW_SELF_BYTES`) into the resolver's cache, as a download would, for a host that knows the build of a device that doesn't send it.
- `ClientConfig::resolver(&'static Resolver)` (EVO-80): the snapshot resolver of one connection, `Resolver::global()` by default; introspection, global trait paths and the local cache of downloaded APIs go through it, and a resolver without a cache keeps nothing on the machine.
- A property, return value or stream item of a type without a definition decodes as `ValueOwned::Opaque` (EVO-80).
- `CallError::Common(CommonErrorOwned)` and `Error::common()` (STD-16): the common error a device or the hub answered a call, read, write or stream open with (`ErrorKind::Common`), for an item with an error type of its own as a `CallError` variant (`CallError::common()`), for one without through `Error::common()`. It converts into `wire_weaver::call::CallError::Common`; `Error::call_kind` folds it (`Busy` is `Overloaded`, ...). The crate re-exports `ww_error`. Exhaustive matches on `CallError` need the arm.
- `quantity::CodedType::light(raw)` (STD-112): the light a code means through its codec's transfer curve, a `ww_self::units::Light` (exact where it is a rational, the float edge). `coded_of` reads a `Coded<Transfer<Q, C>, ..>` (a 10-bit PQ pixel), its `codec` `Q`'s definition with `curve` set; `DynQuantity` reads and writes it as `Q`'s signal.

### Breaking

- A `BadIndex` answer converts into `wire_weaver::call::ErrorKind::BadIndex`, no longer `Internal` (CLT-58).
- `Commander::info`, `device_api_info` and `device_introspect` (and `DynClient`'s) return owned values: a reconnect may replace them (CLT-81).
- Several addresses race instead of being tried in order: the fastest to open wins, not the first listed (CLT-80).
- `TotalsSender::run(sink, &Commander)` replaces `run(sink, state)` and returns a spawnable future holding neither (CLT-75).
- `Command::StopAttempt` (CLT-75) stops a connection attempt under way, keeping streams: exhaustive matches add the arm.
- `Command::SendMessage` has a `trace: Option<wire_weaver::TraceContext>` field (SRV-47) and `Command` a `CallerGone` variant: code building the command adds `trace: None`, exhaustive matches add the arm.
- `tap::track_number` and `tap::track_of` are gone (ww_tape READ-5): `tap::link_stream_of` reads a track's link and stream from its definition.
- `in_process::WsPort` is a stream of pipes, no longer a `ws::Socket`: serve it as `WsConnection::new(IoSocket::new(port))` (TR-19).
- The local-socket transport runs on futures-io streams through the new `byte_stream` feature, which `local_socket` turns on (TR-19).
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- Features `can`, `i2c` and `uart` are removed: they enabled nothing. Drop them from `features = [..]`.
- `tap::What::Gap { items }` and `Stats::records_missed`: exhaustive matches on `What` need the arm (TR-14).
- `ClientConfig::tap` takes a `tap::TapSource`, which makes each link's `ww_tap::Tap` (a `Recorder` converts into one); `Command::Connect::tap` is an `Option<TapSource>`. `tap::default_recorder()` is removed: a client without a tap records nothing (TR-14).
- `Command::RegisterTracer` gets its `TraceEvent`s straight from the link's tap, as they happen, without a recorder; `TraceEvent` is `Clone` and `Debug` (TR-14).
- The tap decoder reads tape format 1: definitions on track 0; a session is news only when it changed (STD-135).
- Snapshot lookups take the resolver (EVO-80): `decode_introspection(bytes, resolver)`, `envelope::explain_request(bytes, root, resolver)`; `tap::Decoder::with_resolver` (default `Resolver::global()`).
- `snapshots` is `ww_snapshots`: `Resolver::global().snapshot(v)` replaces `snapshots::get(v)`, `all()` is gone (EVO-80).
- `ErrorList` gains `common` (STD-16): the `CommonError(..)` entry of an item's list; `with_common_error_list` on `PreparedCall<T, Error>`, `PreparedWrite<Error>` and `PreparedStreamOpen` (items without an error type); opening a stream function returning plain `T` gives `(T, stream)` (`OpenValue<T>`).
- `tap::What` gains `BadBody`, `Stats` gains `blocks_bad`: a coded body that doesn't decode is reported (STD-129).

### Fixes

- Removed `PreparedConnection::connect_promise` and `PreparedDisconnect::promise`: they only panicked.
- A connect opens a cached device API by its file name and lists the cache only on a miss: 1-13 ms less with 6000 files (CLT-79).
- A `Commander` dropped in a task of a multi-thread runtime no longer blocks its worker while it waits for the event loop: 50 dropped clients took 0.65 s, now 25 ms (CLT-79).
- A WebSocket address that doesn't answer fails after the link setup timeout instead of the OS's TCP connect timeout (CLT-75).
- A hub reconnect's backoff and give-up time run on tokio's clock: a test on the paused clock moves them (CLT-75).
- `HubUnavailable::NoExecutable` names the install of ww_tools' `ww` instead of `cargo install wire_weaver_cli`, which has no binary.
- A live handover's commit waits for the hub's answer, `adopt::ADOPT_COMMIT_WAIT`, instead of the 1 s default (CLT-44): a loaded hub opening the device was taken as gone, and the holder's paused calls failed.
- The cache of downloaded APIs is written whole and renamed into place: a reader never sees half a file.
- A common error answered as the protocol's error event is checked against the item's `#[errors(..)]` list like the device's own error (STD-16); before, it bypassed the strict check.
- The tap decoder takes sticky records from a describe copy unless it read that run's own describe blocks (STD-129).
- The tap decoder tells a describe copy by its header mark, not by its seq, and counts lost blocks per run (STD-129).
- The tap decoder reads the records of blocks with a coded body (STD-129).


### Breaking

- The tap decoder reads tape v2 (STD-117): times from the tap's clock, `Decoder::wall_ns_at_zero` from its clock map.

- Priorities have 8 levels (EVO-76, `wire_weaver::Priority`): `.priority(p)`, `Commander::set_default_priority` and `ClientConfig::default_priority` take `0..=7`, urgent from 4 (`Priority::URGENT`); `.urgent()` and the named constants are unchanged in meaning. Requests carry the priority in 3 bits and a reserved bit (`ww_client_server` EVO-76); the request explainer (`ww tap`, `envelope::explain_request`) shows `priority` as a `u3` and the `reserved` bit.
- Wire (EVO-73): a counted stream's open and resume carry `StreamOpen { raw }` instead of a codec offer; the host decodes whatever codec the device declares in `StreamOpened::codec`. `ClientConfig::stream_compression(false)` and `PreparedStreamOpen::compression(false)` set `raw`. A device that declares a codec this host doesn't know (`StreamCodec::Unknown`) gets its stream closed and opened again with `raw`, instead of a failed open (test `unknown_codec_reopens_raw`).
- Resource paths are `ww_client_server::ResourceIndex`es (STD-115), the same bytes: `Commander::set_base_path` takes and `base_path` returns a `Vec<ResourceIndex>`, `DynResource::index_chain` returns `&[ResourceIndex]`, and `multi::PropertyPath`, `CallPath` and `WritePath::absolute_path` return `Option<Vec<ResourceIndex>>`. `MultiIndexOwned::List` holds `ResourceIndex`es (`ww_client_server::resource_path([0, 1]).to_vec()`).
- `observe::ObserveMode` and the other `ww_client_server` types this crate re-exports carry typed numbers (STD-115): `ObserveMode::Periodic { every }` and the other modes hold `Micros<UNib32>` (no `_us`), `ObserveRefused::index` is a `ResourceIndex`. `observe::on_change`, `periodic`, `on_change_or_beat`, `samples`, `samples_every` and the dynamic client's `observe` take a `Duration` as before. Code that builds a mode by hand writes `ObserveMode::Periodic { every: Micros::new(UNib32(1_000)) }` (`ww_client_server::ww_si::Micros`).
- `quantity::DynPrefix::Exact`'s `magnitude` is a `Box<Magnitude>`: exact_units' `Magnitude` grew to over 200 bytes (its `Fraction`, NUM-33), which made every `DynPrefix` that large, the common `Si` one too. Code that builds the variant by hand wraps it in `Box::new`; `DynPrefix::new` and `DynPrefix::magnitude()` are unchanged.
- `ObserveEvent` has a new variant `Ended` (API-63): a `match` over it needs an arm.
- Typed stream handles carry the item time's type (CLT-70): `BatchItem<T, Tf = Second>`, `Batch<T, Tf>`, `StreamEvent<T, Tf>`, `Stream<T, Tf>` and `PositionedStream<T, Tf>` with `t: Option<Tf>`; a timed batched stream's handle is `PositionedStream<T, <Tm as TimePoint>::Full>`, so a default one gives `t: Option<DeviceMicros<u64>>`, unwrapped by `ww_si::TimeUnwrapper`. Code naming these types for a timed batched stream adds the parameter; untimed and observe streams keep `Second`. `Unpack<T, Tf>` is a trait object (`Send + Sync`), `unpack_timed::<T, Tm>()` and `unpack_untimed::<T>()` return it boxed, `PositionedStream::batched` takes it, `Commander::prepare_stream_resume<T, Tf>` names the time type. The dynamic client hands a time point on as a `Second` `U64` in the point's step.
- New `Error::ReconnectedOnAnotherLine { device, old_wire, new_wire }` (CLT-63): `Commander::reconnect` used to refuse any reconnect whose device reports another API than before with the generic `IncompatibleResource`; it now names both wire lines when the device came back on another one it also speaks (a DFU to new firmware, caught only past link setup, which already refuses any other line). The hub-supervised reconnect (CLT-40) gives up with the same message. An exhaustive `match` on `Error` adds the variant.
- A `Coded` read with a spare code of its codec (exact_units codec-niche, EVO-49) is refused, naming the code and the codec; `DynQuantity::from_value` gives `None` for one. A model saved before has no `spare` in its codec definitions (`MarkerDef::Codec`'s bytes changed).
- w0, the design line (EVO-41): a client on `w0.x` connected to a device whose API hash differs and whose introspection data is unavailable refuses every call into its API with the new `Error::DesignLineUnchecked`, since `#[since]` means nothing on w0. With the device's introspection data it compares every resource as on any line, whatever the two w0 revisions; equal hashes still need no download, as the hash is over the device's own introspection bytes. An exhaustive `match` on `Error` adds the variant.
- `WwClient::try_from_cmd(cmd) -> Result<Self, Error>` is now the trait's required method (CLT-62), `from_cmd` a
  provided one that unwraps it with a panic (sound to call only where `try_from_cmd` can't answer `Err`, e.g. a
  client of one wire line). Every `impl WwClient` (every generated-pattern client, `tests`, `examples`, `ww_hub`,
  `DynClient`, `HubClient`) changes its `fn from_cmd(cmd: Commander) -> Self { Self { cmd } }` to `fn
  try_from_cmd(cmd: Commander) -> Result<Self, Error> { Ok(Self { cmd }) }`; a facade of several wire lines
  (`ClientConfig::speaks`, EVO-28) overrides `try_from_cmd` instead and returns the new `Error::NoClientForLine`
  for a line it has no client of, rather than `unreachable!`. `PreparedConnection::connect` and `connect_blocking`
  call `try_from_cmd`, so that failure is now a connect error, not a panic. Code matching `Error` exhaustively
  handles the new variant.
- `quantity::DynQuantity` gets a new field, `origin: Option<ww_self::OriginDefOwned>` (CLT-65): set by `from_value`
  for a `Point<O, Fixed<U, P, T, B>>` whose coord's unit matches the origin's own (refused otherwise, a malformed
  bundle), so a struct literal needs it (`None` for everything else). `is_quantity` answers `true` for a `Point`
  too. With `origin` set, `Display`, `to_f64` and `to_si_f64` show and convert the quantity through the origin
  exactly — the offset and step as a ratio first, not cancelled in plain `f64` (that lost precision for almost
  every raw value, found in review) — its own scale and symbol (`25.5 °C` for a reading whose `unit` is `Kelvin`),
  honoring a `{:.N}` precision; `convert` refuses one with a clear message, convert it through its origin instead.
  `to_value` accepts a `Point` back when its origin matches exactly (the offset cancels, no conversion beyond the
  coord's own scale and storage), and refuses any other origin (CLT-69: the affine between two different origins).
- New `Error::HelloWireMismatch { device, hello_wire, bundle_wire }` (CLT-61): a device whose hello
  (`DeviceInfo::user_api_wire`) names a wire version that differs from the one its own introspection bundle
  (`ApiBundle::wire`) reports is refused, naming both wires, before any `#[since]` check or resource comparison
  trusts either claim. `Commander::resolve_api_match` runs this check first, even when the API hashes already
  match and the connection would otherwise take the `ApiMatch::Identical` shortcut. Code matching `Error`
  exhaustively handles the new variant.
- `quantity::DynUnit::dim()` answers `Option<DimOwned>` (was `Option<Dim<'_>>`; exact_units UNIT-10): the dimension of a tree is now a lazy view over the tree, so the client gives an owned one. Compare with `==` or `as_dim().same(..)`; `exps()` has seven exponents in halves and `bases()` the distinguished ones.
- A conversion of an `AnyQuantity` whose factor keeps a measured constant (μ₀, G; exact_units NUM-10) is refused with a reason, as it has no value without a named set; `DynPrefix::scale_f64` gives NaN for such a scale, and `{:#}` writes such a value in its own scale.
- `quantity::DynUnit::from_si_expr(expr, table)` takes the `UnitTable` the unit's references resolve through (CLT-66, exact_units UNIT-7); new variant `DynUnit::Ref(MarkerIdOwned)` for a reference no table lists (shown by its name, no dimension, written back as the same reference). `DynQuantity::from_value` resolves an `AnyQuantity`'s references through the bundle, then `ww_si::units::TABLE` (`quantity::units_of(bundle)`), and `to_value` compacts what it writes into an `AnyQuantity` against the bundle, so the API's units go out by reference (STD-107).
- `quantity::DynUnit::Named` holds the unit's `exact_units::UnitDefOwned` (STD-106, exact_units UNIT-7), its identity included, instead of `name`, `symbol`, `dim` and `scale: Scale`; `DynUnit::offset()` is gone with offsets (`exact_units` has no affine units, °C is a point), and so are the refusals of a unit with an offset in `convert`. The run-time side is reworked with STD-74.
- `ClientApi` has a new public field `other_lines` and `Error::IncompatibleDeviceProtocol` a new field `host_other_wires` (EVO-28): a `ClientApi { .. }` literal or a full pattern on the error needs them. The error names every line a host speaks (`this host's clients at wires w2.1, w1.2`) and says to update the host when the device is newer than all of them.
- Link setup decides on the wire line, not the crate version (EVO-25): `ClientConfig::client_version(version, wire)` takes the wire version of the client's API root, carried as the new `ClientApi` (`generated`, `dynamic`, `is_dynamic`) in `Command::Connect::client_version`. A device of the same API crate on the same wire line connects whatever its crate version, so a crate breaking bump that keeps the wire (EVO-22) no longer refuses old devices. `Error::IncompatibleDeviceProtocol` is a struct variant `{ device, device_wire, host, host_wire }` and says which line each side is on and who should update. `DeviceApiInfo::user_api_wire` comes from the device's `DeviceInfo`, so `#[since]` is checked without introspection data too.
- USB: the host writes its hello as the frozen packet and checks every received packet for the device's hello before the framer (EVO-23), so a device whose framer is of another generation fails with `IncompatibleGeneration` naming the framer. The tap decoder reads hello packets the same way; on a link with the frame counter, the hello packets carry no prefix and are not counted as checked.
- UDP (sockets and in-process): the host writes its hello as the frozen datagram and checks every datagram for the device's hello before the framer (EVO-23), as on USB; the tap decoder reads UDP hello datagrams the same way.
- RTT: the host writes its hello as the frozen stream bytes and scans what it reads for the device's hello before the framer (EVO-23), as on USB and UDP.
- Frozen hello (EVO-23): link setup opens with `Message::Hello` and waits for the device's hello before `DeviceInfo`. New `Error::IncompatibleGeneration { layer, device, host }` names the layer whose generation differs and says to update the host (or, for an older device, to use a host that still speaks it); new `Error::UnknownPeerFormat { kind, bytes }` reports a setup message the host can't read with its bytes. A device from before the hello fails with `Error::IncompatibleLinkVersion` ("before the hello"); `DeviceInfo::dev_link_version` no longer decides. Code matching `Error` exhaustively handles the two new variants.
* `#[since]` is compared with the device's wire version instead of its crate version (EVO-24): `DeviceApiInfo::user_api_wire: Option<WireVersion>`, from the device's introspection data (`ApiBundle::wire`); while it is unknown (no introspection data, link setup doesn't carry it yet, EVO-25) `#[since]` isn't checked. `Error::OlderProtocol` is a struct variant, `{ device, device_wire, required }`, and says `is at wire w1.0, the operation needs w1.1`. Struct literals of `DeviceApiInfo` add `user_api_wire`.
- NaN written into a float `Fixed` whose bound isn't `MaybeNan` is refused before sending, and refused on decode (STD-105, exact_units NUM-19); ±∞ is a value. A plain-number write takes `f32::NAN`, `f32::INFINITY` and `-f64::INFINITY` (the text `ww explain` prints for them).
- Methods whose arguments differ only in trailing ones are compatible at connect time when the wire is (EVO-22): a newer client's extra trailing arguments are skipped by an older device, a newer device's are read as their defaults (incompatible without one). The dynamic client writes arguments through `ValueOwned::ser_args_dyn`: a `#[flatten]` argument is called with its struct's fields, trailing arguments with a default may be left out, and the error for a wrong count says `takes N to M arguments`.
- `DeviceApiInfo` has a new field `image_facts` (SRV-56): what the connected firmware image chose at build time, code built with a struct literal adds it. Observing with `ObserveMode::Samples` on an image that says `no_observe_samples` fails with `Error::Unsupported` before sending, in `subscribe` and `configure`, where it used to succeed with the property in `Granted::refused`. A device that doesn't say so still answers with the refusal. `Error::is_unimplemented` is true for `Error::Unsupported`, as `Error::kind` already was.
- `local::ItemStream`, `local::item_stream` and `local::BoxFuture` are re-exports of `wire_weaver::call`'s (SRV-48): an `ItemStream` yields `Result<T, wire_weaver::call::Error>` instead of `Result<T, StreamError>`, the `StreamError` is the error's cause.
- `quantity::DynQuantity::prefix` is a `DynPrefix` (`Si(Prefix)` or `Exact { symbol, magnitude }`, a `Fixed`'s binary or own scale, CLT-54) and `DynQuantity` has a new field `storage: Option<Storage>` (`Some` for a `Fixed`): build one with `DynQuantity::new(prefix, value, unit)`, compare a prefix with `Prefix::Milli.into()` or `q.prefix.si()`.
- `ww_si::Prefix` has binary prefixes, the scale families `Pow10`, `Pow2`, `FullScale` and `Unknown(u16)` (STD-59, DER-25): `clock_sync::DeviceTime` works for a device clock in any of them but `Unknown` (an RTC counting `2⁻¹⁵` s), `client::seconds` scales by `Prefix::scale_f64`; `quantity::DynPrefix::Si` holds any of them (a `Fixed`'s `Ki` or `Pow10<-4>` scale too, `DynPrefix::Exact` only for one no `Prefix` is), `DynPrefix::magnitude()` answers `Option<Magnitude>`, `None` for `Unknown`.
- `quantity::DynUnit::Named::dim` is a `ww_si::DimOwned` (angle, information and counted bases, STD-60), `DynUnit::dim()` answers `Option<Dim<'_>>`: compare with `same` or through `exps()` / `counted_bases()`.
- At connect time a resource whose transparent wrapper's unit, prefix or bound differs from the device's (EVO-15, `ww_si::Fixed<Second, Micro, u64>` on the client, `Fixed<Second, Milli, u64>` on the device) is incompatible: the bytes are the same, but the value means another quantity, or one side refuses values the other writes. A plain `T` on one side and a wrapper of `T` on the other stays compatible.
- `multi::call_array` / `call_array_blocking` take any `CallPath` builder: the generic parameters are `<C, F>` instead of `<T, F>` (a turbofish `call_array::<u8, _>` drops the `u8`), and they answer `Vec<C::Output>`, which is `Vec<Result<T, ErrorOwned>>` as before for methods without `Result` (CLT-48). The hidden `multi::CallPath` trait has `Item` (wire value) next to `Output` and an `output` method.
- Default-priority traffic follows one rule (CLT-50): a frame goes out when it is full or when the device's accumulation window is over. The flush as soon as the tx task had nothing else waiting (CLT-37, for windows under 1 ms) is gone: a lone request now waits for the window (250 µs on USB HS, 1 ms on FS with `UsbTimings::fs_higher_speed`). Mark a request that must not wait `.urgent()`. `internal` users: `TxInput::Idle` and `TxCore::wants_idle_flush` are removed.
- `evolution` is a re-export of the new `wire_weaver_evolution` crate (EVO-11), where the checker lives now, together with `layout` and the type rules of `compat`; paths like `wire_weaver_client::evolution::compare` keep working. `evolution::Report::breaking` is a `Vec<Finding>` (the rule broken and the message) instead of `Vec<String>`: use `finding.message`, or its `Display`, which adds the rule.
- `Error::DeviceNotFound` has the new field `over_rtt` (TOOL-20): the message says `No debug probe found` or lists the probes that didn't match instead of talking about WireWeaver USB devices; code building the variant sets it. The filters in the message name the RTT target, and the filters after it as `probe ..`.
- `clock_sync::Fit` has two more public fields, `max_rtt` (the longest round trip of the samples used) and `rate_sensitivity`: code that builds a `Fit` with a struct literal adds them (`0` / `0.0` for a fit without a measured slope).
- `adopt::LinkSnapshotOwned` is split into a medium-independent and a medium part (CLT-44): `adopt::HandoverOwned { client_version, key, link, medium }` with `link: LinkResidualOwned` (token, `DeviceInfo`, seqs, requests in flight, streams, observed levels, `full_only`, ping timers) and `medium: MediumResidualOwned { kind: MediumKindOwned, bytes }`, bytes that only the medium of that kind decodes (for USB its endpoints and the framers' carry, which were `MediumOwned`, `tx_frame`, `rx_partial`, `rx_staged`, `rx_next_frame`). `MediumOwned`, `FrameAtOwned` and `PartialOwned` are gone from `adopt`. `internal::Adopted::new(link, medium, tag, forward_timeout)` takes the two residuals instead of a snapshot. A hub and a holder of different minors never adopted each other's links, so deployed hubs are not affected beyond that.
- A direct connection steers its device's clock onto the PC's UTC by default (CLT-46), when the device serves
  `ww_timebase::Clock` with `host_sync`: a task of the connection reads `now()` a few times a second and sends steer
  points. `ClientConfig::clock_sync(false)` (or `WW_CLOCK_SYNC=off`) keeps the old behaviour; a program that steers
  with a `ClockSync` of its own should turn it off. A connection without introspection data (`traits_only`) tries
  `Clock::now()` once to find out. New default feature `clock_sync` (dependencies `ww_timebase`, `ww_date_time`).
- `internal::Command::Adopt { adopted }` is new (CLT-44): an exhaustive match needs the arm.
- `EventLoopExitReason::HandedToHub` is new (CLT-43): an exhaustive match needs the arm. `holders::Holder` has the new
  public field `handover` (the holder's socket for a polite handover, empty if none): code building a `Holder` sets it.
- RTT takes its lock-file claim in the event loop's `connect` (on the tokio runtime) instead of on the probe's IO thread,
  still before the probe is opened; both halves of a USB, RTT or `ipc_exclusive` link keep the claim, so it goes once
  both closed the medium.

- `EventLoopExitReason::DisconnectFromDevice` carries the `DisconnectReason` the device (or the ww hub) sent.
- `Command::Connect` has the new field `keep_streams_on_loss`: when the link goes rather than being disconnected on
  request, counted and reliable streams, observed levels and sinks stay for a resume as after
  `disconnect().keep_streams()` (set by the reconnect through the hub, CLT-40); `false` keeps today's behaviour.
- `Selected::Device` (internal) and the `Error` enum: `Error::HubRefused { target, status, why, hub_version }` is new,
  a refusal of the hub's preamble answer (before, a refusal became a `ConnectFailed` string); exhaustive matches need
  the arm. A local socket connection (`ipc_path`, `hub_api`, `hub_device`) opens its tunnel before the event loop
  starts, so a refusal fails `connect()` as this error.
- `DeviceApiInfo` has a new field `host_max_message_size` (CLT-55): the longest message this host takes, as sent in link setup; code building one with a struct literal adds it. `Error` has a new variant `MessageTooBig { what, len, limit }` (`what` is a `wire_weaver::call::MessageKind`, `Request` or `Reply`): exhaustive matches need the arm.
- `Error::OlderProtocol` gets `crate_id`, the crate whose wire revision the device lacks (EVO-26); its message names it (`has ww_board_info at wire w1.1`). Patterns with all fields add it.

### Fixes

- The tap decoder takes no session from a writer's describe copy (STD-122): a finished capture no longer ends in a stale session line.
- `ensure_running`'s wait for a freshly started hub to answer on its socket (CLT-39) was a 2 s deadline: a hang detector for a hub that never comes up, not the happy-path speed, since an early exit of the child is caught at once regardless. On a loaded PC, spawning the process, starting its runtime and binding the socket can genuinely take longer than 2 s, failing `ensure_running` with `NotReady` although the hub was still coming up. `READY_TIMEOUT` is now 15 s, `START_LOCK_TIMEOUT` (a second client waiting on the first one's start, which must cover `READY_TIMEOUT`) 20 s.
- `quantity::parse_quantity(text, None)` refuses a number without a unit symbol (`"5"`): it used to read it as whichever `ww_si` unit came first, every unit matching the empty symbol (EVO-28). With the unit given, a number alone is still in the unit itself.
- `follow::Follow::left`: waits, bounded, until no device with the serial matches a predicate (the boot ROM stays on the bus for the reboot delay); returns whether it left.
- Builds `RequestKindOwned::Observe` with the boxed body and reads `RequestKind::Observe`'s body with `RefBox::read` in the request envelope (SRV-54, `ww_client_server`'s breaking change); nothing changes for users.
- A `Commander` dropped on the thread of a current-thread tokio runtime that runs its own event loop (`#[tokio::test]`, `new_current_thread`) no longer blocks that thread for 50 ms: the event loop can't get to the disconnect while the thread waits, so the wait never succeeded and stalled everything on the runtime. The disconnect is handed over and goes out once the thread is back in the runtime; `disconnect().asynch().await` waits until the device is released. On a multi-thread runtime, and on other threads, the drop still waits up to 50 ms so that a program exiting right after has said goodbye.
- `#[since]` is checked against the device's API version in full (`major.minor.patch` in order): before 1.0 only the patch was compared and after 1.0 only the minor, so after a breaking bump (`0.5.2` -> `0.6.0`) items marked `#[since = "0.5.2"]` looked newer than the device and calls failed with `Error::OlderProtocol`. A breaking bump now starts a new line in which all older markers count as present; markers no longer need rewriting on a breaking bump (`docs/evolution/versions.md#since`).
- `Stream::into_item_stream` ends when the device closes the stream (CLT-55). Before, the device's `Close` was the stream's last item, an `Err(UnexpectedEvent(..))`, so a result set sent as a stream failed at its end when read through a local trait.
- `quantity::DynQuantity::from_value` reads a `ww_si::Quantity` in a binary prefix or a scale family (STD-59): the value is decoded by the derived type, so `ww` shows `32768·1/65535` where it showed the raw struct; one in a scale of a newer version shows as `5·<scale 1000>`, `to_si_f64` is `None`.
- `quantity::unit_of` / `is_quantity` / `DynQuantity::from_value` recognise `ww_si::Quantity<U, B>` (STD-59: the bounds `B` are the second argument in the model, `Unbounded` included) as well as a device's `Quantity<U>` built before it; with only one argument accepted, every quantity of a new device read as a plain struct.
- A `MultiCall`/`MultiRead`/`MultiWrite` tuple may name the same resource more than once, e.g. two `i2c_write` calls (CLT-49): it failed with `Error::MultiReq("resources are identical ..")`, now the id repeats in the request's index list and the answers come in tuple order. No device change needed.
- An accumulation window of `W` costs at most `W` (CLT-53): the tx task waited for it with tokio's timer, which rounds up to whole milliseconds, so a 1 ms window cost ~2.2 ms per request. It now waits on a fine timer (a thread per process for deadlines under 2 ms away), within tens of µs.
- RTT: the RAM scan attaches to every control block it finds and takes the one with `ww_up` / `ww_down`, and retries within its window while the one found has none: probe-rs takes the first `SEGGER RTT` of a RAM region, which after a flash can be the previous firmware's, left in RAM (Nucleo G0B1RE, 23 Oct 2026: `no channel named 'ww_up'` with garbage names). `hub::take` waits for the hub to open the device up to 15 s instead of the 1 s default request timeout: over RTT the open (RAM scan, link setup) takes longer, and `ww hub take rtt:..` said `Client(Timeout)` although the hub had taken it. A probe another program claimed (`ProbeCouldNotBeCreated(Usb(..))`, e.g. `probe-rs attach` on an ST-LINK) now names its holder from `/proc` and keeps the USB cause instead of only `The debug probe could not be created`.

- Dropping the last `Commander` waits until the event loop closed the transport (a few ms), 50 ms at most, instead of always blocking 50 ms; with the snapshots parsed one at a time (`wire_weaver_snapshots`), a short program through the ww hub (`ww hub status`) connects, calls and disconnects in about 15 ms instead of 150-300 ms. Found by a `ww hub` test hitting its 3 s limit on a loaded PC.
- `holders` lock files are one per device key (CLT-45): lower-case letters, digits and `-` stay, every other byte of the key is `_xx` (was `_` for any of them, so `usb:..:a:b` and `usb:..:a_b` shared a file and a crafted USB serial could make another device look held). A name over 200 bytes, and a handover socket path too long for a Unix socket, is `_h` and the key's SHA-256 (was FNV-1a for the socket). A held lock file whose content names another key reads as an unknown holder. Lock files of programs built before this change aren't seen by programs built after it (holders are unreleased so far).
- `local_socket::device::device_medium` accepts clients in a task of its own: `wait_connected` was not cancel-safe, and a server waiting on it next to a timer dropped a client in the middle of its preamble (the client saw `Connection reset by peer` or `Broken pipe`). The next client still waits in the backlog until the current one leaves.
- A request whose bookkeeping reached the receive task after it exited (the link going down while the request was sent) fails with `Error::Disconnected` instead of `RxDispatcherNotRunning`.
- The other side closing the medium in answer to our `Disconnect` ends the event loop as asked (`DisconnectCommand`) instead of as a lost link: no `rx exiting with: Transport specific error` ERROR log at the end of a short `ww hub ...` call, and streams aren't kept for a reconnect after a plain `disconnect()`.
- A call (or any command) while no event loop runs, after the link went down or `disconnect().keep_streams()` and before `Commander::reconnect()`, fails at once with `Error::Disconnected` instead of waiting in the command channel until someone reconnects (CLT-36): a keeper task holds the channel between event loops and answers what comes in; `reconnect()` takes the channel from it and gives it back.
- `connect_blocking()` reaches a local socket (`ClientConfig::ipc_path` / `hub_api` / `hub_device`, TOOL-18): its interface loop had no `InterfaceKind::Ipc` branch, so every blocking connect through a local socket or the ww hub failed with "no devices found" even with one answering; `wire_weaver_py`'s `connect(hub_device=...)` and `hub()` are the first callers.
- A `LoopbackTest` sent while link setup still runs waits for the link instead of failing with "not connected".
- `holders` (CLT-38) find the runtime dir with `ww_local_socket::runtime_dir()`, the hub's own: `/tmp/ww-<uid>` on Linux without `XDG_RUNTIME_DIR` (was an error), `WW_RUNTIME_DIR` honoured, a symlinked dir refused; the `rustix` dependency is gone, and the crate builds without warnings on Windows and macOS.
- `#[since]` of a resource is compared with the device's wire version of the crate that declares it (EVO-26), not always with the API root's: `ww_board_info`'s `set_reworks` (`w1.2` of `ww_board_info`) was refused on every device whose API root is at `w1.0`. Markers of the API's own crate still fall back to the root wire version when the device's API is unknown; a `ww_stdlib` crate's markers are checked only with the device's introspection data.

### Features

- The dynamic client reaches keyed arrays (CLT-72): `DynResource::by_key`, `key_ty`, the companion as a level (`flow_keys.key[3]`), and `walk`, `walk_on` over paths with keys (`flow[FlowKey { .. }].packets`, `parse_path`). Its key reads and `keys` stream feed the key cache.
- `Commander::keyed`, `Keyed` and `KeyStream` (CLT-72): elements of a keyed array by key, through a bounded key cache per array (`KEY_CACHE_ENTRIES_MAX`) fed by `index_of`, key reads and the `keys` stream. A `Removed` event, a `BadIndex` answer to a request under the element or a reconnect drops entries. Depends on `ww_keyed`.
- The dynamic client knows `keyed!` items (API-67).
- "documentation updated" (EVO-69): a device that reconnects with the same API and other docs is logged so (`DeviceApiInfo::docs_updated_since`), and a skipped definition the host has with other docs is put back by its shape and logged, not refused.
- Observers of an element of a resource array (API-63) end when the device removes it: a `StreamSideband::Close` at an observed level's path gives its observers `ObserveEvent::Ended`, then `StreamError::Closed`; `configure` on them fails, and observing the path again starts a new level. The dynamic client observes an element by its path (`DynResource::index`).
- `ItemTime` (CLT-70): what an item's time can be (`Second`, a full `TimePoint`), and `ww_si` re-exported for generated code.
- `Commander::reconnect_as<T: WwClient>` (CLT-63): like `Commander::reconnect`, but on a device that comes back on
  another wire line this connection also speaks (a DFU to new firmware, EVO-28), picks `T`'s client of that line
  again instead of refusing; on the same line it resumes streams exactly like `reconnect`. `facade!`'s generated
  enum gets `reconnect(&self) -> Result<Self, Error>` built on it, so `Thermo::reconnect()` picks the client of
  whichever line the device is on now. Kept streams, sinks and observers end on a line change (their resource
  paths assumed the old one) instead of trying to resume; use what `reconnect_as` returns, not the value it was
  called on.
- `facade!` and `facade_line!` (CLT-64): an enum facade over the generated clients of several wire lines of one API, from its operations listed once, all enum dispatch with nothing boxed. A trait per line (`line::V3`) that the line implements for its client, each operation required on every line but those its `#[unsupported(V1, needs = "..")]` names, which answer the new `facade::Unsupported`; a `stream`/`sink` operation gets an enum of its own over the lines' receivers with `recv()`/`send()`. New module `facade` with `LineClient`, `Receives`, `Sends`, `Lacking` and the static adapters `StreamOf`, `SplitStreamOf`, `ObserverOf` and `SinkOf` (moved from `tests/thermo`, no longer boxed). Misuse is a compile error naming the operation (trybuild tests, `just test-facade-ui`). See `docs/evolution/multi_line_host.md`.
- ±∞ written into a `Finite` float `Fixed` is refused before sending (STD-104).
- `quantity::coded_of` and `CodedType`; `DynQuantity::from_value` reads an `exact_units::codec::Coded` value as the `Fixed` its code means, and `to_value` writes a quantity by its exact code, refusing a value between two codes with the nearest one named (STD-109).
- `quantity::point_of(ty, bundle)` (CLT-65): `ty`'s origin and `F`, `None` for any other type. `DynQuantity` gets
  `symbol()` (the origin's own symbol for a point, the unit's otherwise) and `origin_name()` (`O`'s marker name,
  `None` for a plain quantity). `quantity::DynCount::to_value(ty, bundle)` writes a count already in hand (`DynCount
  { kind: CountKind::Seq, value, of }`) back into an `Index`, `IndexFrom1` or `Seq` of the same kind and what it
  counts, its number converted exactly into the target's own storage (refused when it doesn't fit, review: it
  used to go in unchecked) and checked as the device checks it (bounds, an `IndexFrom1`'s 0): a Rust caller no
  longer builds the device's struct type by hand.
- `units::Of<Q, U>` (exact_units UNIT-8) is shown and converted as `U` by `quantity::DynUnit`, as its `UnitExpr` is `U`'s; the quantity is in the model (`ww_self::units::CanonicalUnit::quantity`).
- A host speaking several wire lines of one API (EVO-28): `ClientConfig::speaks(ClientLine)` adds a line from a generated client's `client_line()`; the first call sets the version and introspection data as `client_version` and `introspect_client` do. Link setup takes a device on any of the lines and sends the version of that line's client, the Commander gets that line's introspection data, so a facade bundling clients of several lines connects once and picks its client in `WwClient::try_from_cmd` (CLT-62) by `DeviceApiInfo::user_api_wire`. A line of another API, or two clients of one line, are refused when connecting. New `ClientApi::wires` and `ClientApi::for_device`. See `tests/thermo`.
- The hub preamble carries this program's generations (EVO-23, `TAG_GENERATIONS`), which the hub serves by.
- Compressed introspection data (INT-16): downloads (`Introspect::get`, `download`, the blocking ones, promises), the connection's introspection at link setup, `decode_introspection`, `ww tap`'s bundles and an embedded client bundle are decompressed when they are compressed (`ww_self::compressed`, told apart by the first bytes); data that is neither a bundle nor compressed is an error naming its magic. Hashes are checked and bundles cached over the decompressed bytes, so a compressed device shares cache entries with a plain one of the same API.
- `Introspect::download_promise`: the promise counterpart of `download`, skipping the cache lookup (`get_promise` now calls it on a cache miss).
- Global trait paths resolved on the host (SRV-53): a device with introspection no longer resolves `GlobalFull` or `GlobalCompact` paths itself, so the client finds the trait in the device's introspection data (its crate in a protocol compatible version and its name, the first one depth first; a trait under a resource array at index 0, which the device's own lookup can't reach) and sends the request with the absolute path, cached per connection. With the device API known at connect, requests with a global path go out absolute right away (a capture names them by the device's API). On a `traits_only` connection they go out as before, and on `TraitNotFound` for a `GlobalFull` path the event loop gets the introspection data (from the cache or the device) and sends the request again with the absolute path; later requests are resolved at once. Trait clients, `DynClient::global_attachment`, `ww` commands and the hub work unchanged; a trait the data doesn't have is still answered with `TraitNotFound`.

- `Error` and `CallError<E>` convert into `wire_weaver::call::Error` and `wire_weaver::call::CallError<E>` (SRV-48), the client's error kept whole as the cause (`Error::call_kind()` says which kind: a timeout is `DeadlineExceeded`, a lost link `Unavailable`, a missing item `Unimplemented`, a message over the link's limit (`MessageTooBig`, CLT-55) `MessageTooBig` with which message, its length and the link's limit); `StreamError` converts too. `PreparedCall`, `PreparedRead`, `PreparedWrite` and `PreparedStreamOpen` have `with_call_context(&CallContext)`: its priority unless it is `NORMAL`, its deadline as the timeout.
- `in_process::ws_device(path)` registers a simulated WebSocket device (TR-22, features `in_process` and `ws`): the host runs the `ws` transport's client over an in-memory pipe, the device serves the returned `in_process::WsPort` (a `ww_device::ws::Socket`) with `ww_device::ws`. Tests on tokio's paused clock then decide the order of both ends' frames exactly. Feature `ws` turns on `ww_device/ws` (when `ww_device` is in) and `tokio/io-util`.
- `in_process::udp_device(path)` registers a simulated UDP device (TR-21): the host packs messages with the UDP framing (frame counter, CRC-32), the device serves the returned `in_process::UdpPort` (a `ww_device::udp::DatagramSocket`, addresses `in_process::UdpAddr`) with `ww_device::udp`. A datagram never waits in a kernel, so tests on tokio's paused clock drive both ends' accumulation windows and link setup retries exactly. Feature `in_process` turns on `ww_device/udp`.
- `local` module (CLT-57): `BoxFuture`, `ItemStream<T>` (a boxed `futures` stream of `Result<T, StreamError>`) and `item_stream`, the types of an API's local trait; `Stream::into_item_stream` turns a device stream into one.
- Turns on `ww_si`'s `customary` (STD-72), now opt-in: the client still knows the imperial and US customary units by name (`DynUnit::from_name`, Python's `convert("Times<PoundForce, Second>")`), and a unit by convention in the API model (`MarkerDef::ConventionalUnit`) reads as a named unit like any other.
- `exact_units` numbers in dynamic clients (CLT-54): `quantity::fixed_of(ty, bundle)` reads an `exact_units::Fixed<U, P, T, B>` from introspection data as a `FixedType` (unit, scale as a `DynPrefix`, `Storage { base, bounds }`, `symbol()` `µs`, `KiB`); `DynQuantity::from_value` gives one for a `Fixed` besides `Quantity` and `AnyQuantity`, shown as the typed `Fixed` shows itself (`1730000000000000 µs` exactly from a `u64`, `4 KiB`, `{:#}` `4096 B`). `DynQuantity::to_value` into a `Fixed` converts exactly into its scale and storage (`5 ms` into `Fixed<Second, Micro, u32>` is 5000, `0.1 ms` 100; through another unit of the dimension when its factor is exact) or is an error naming the type (`not a whole number of µs`, `70000 is out of range for u16`, `6000 is out of 1..=5000`). `parse_quantity_in(text, unit, scale)` reads binary prefixes (`1 MiB`) and a `Fixed`'s own scale symbol. `quantity::stored_number(text, ty, bundle)`: a plain number written into a `Fixed`, `Index`, `IndexFrom1` or `Seq` is the stored number, checked against storage, bounds and an `IndexFrom1`'s 0. `DynCount::from_value` shows `Index`, `IndexFrom1` and `Seq` with what they count: `#3 (Sample)`, `#2 (Item, from 1)`, `seq 41 (Frame)`. `expr::parse_value` (`ww explain` values) takes `q!(5 ms)` and plain numbers for all of them. `DynQuantity::si_parts` gives the SI prefix and number of a quantity of another scale, exactly.
- `quantity::unit_of` / `DynQuantity` know the units of any crate from the definitions the bundle carries (INT-13): a user's `unit! { pub struct Rpm = "rpm", .. }` is a `DynUnit::Named` with its symbol, dimension and exact scale (`1500 rpm`, `to_si_f64`, sent in an `AnyQuantity`) instead of `DynUnit::Unknown` by name and docs; `Per`, `Times` and `Sqrt` are recognized by their definition too. `Unknown` stays for markers without one (hand-written, a bundle of before INT-13, °C until STD-74). See `ww_self::units` for canonical unit expressions.
- `quantity::DynQuantity::convert(&DynUnit)` (STD-72): the quantity in another unit of the same dimension, exactly or an error naming why (another dimension, an offset, no exact factor, no SI prefix that holds the integer whole), never the number reinterpreted: 2 lbf·s is `8896443230521 p(N·s)`. `DynUnit::magnitude()` (the exact factor to SI) and `DynUnit::from_name("Times<Newton, Second>")` (a unit of `ww_si` by the type name `DynUnit::name` writes).
- `quantity` reads the units of the new `exact_units` crate (STD-61): introspection names the markers, `Dim`, `SIExpr` and `Fixed` by `exact_units` (any version) or `ww_si` 0.2 and later, both are units. `DynUnit::Sqrt` is the square root of a unit (`units::Sqrt<Hertz>`, shown `√Hz`), also from an `SIExpr::Sqrt`.
- Methods returning `Result<T, E>` go into `MultiCall` tuples and `call_array` (CLT-48), mixed with methods without `Result`: each position answers what its single `call()` would, `Result<T, CallError<E>>` (`Device` checked against the method's `#[errors]` list, `Unimplemented`, `Client(Error::RemoteError(..))` for the index's own error such as `BadIndex`). Methods without `Result` answer `Result<T, ErrorOwned>` as before. No device change needed. See `docs/api/multi_requests.md#methods-returning-result`.
- Request priority (CLT-50): `.priority(p)` and `.urgent()` on `PreparedCall`, `PreparedRead`, `PreparedWrite` and `PreparedStreamOpen`, `Commander::set_default_priority` / `default_priority`, `ClientConfig::default_priority`; `Priority` is re-exported. An urgent request (`Priority::URGENT`, 8, and up) is flushed at once instead of waiting for the accumulation window, and the device answers it at once too. A multi request goes at the highest priority of its items. `explain_request` shows the request's `priority` nibble.
- The runtime compat check (`compat`) lets a device send an enum variant the client doesn't know when the client's enum has the `#[future_version]` catch-all (EVO-10): it reads it as `Unknown(n)` instead of the resource being marked incompatible; a moved variant is reported as `variant X moved`.
- With the `rtt` feature: `list_probes()` (`ProbeInfo`: VID, PID, serial, probe-rs's name) lists the debug probes without opening them, `rtt_chips(prefix)` the probe-rs chip names, `rtt_chip_known(name)` whether probe-rs knows one, for `ClientConfig::rtt` (TOOL-20, used by `ww --rtt` and its shell completion).

- `clock_sync::Fit::rate_bound_ppb(resolution_ns)`: how far the fitted rate can be from the device's true rate at most, a bound that holds whatever the load (each sample's host time is within half its round trip of the device's reading), `None` for a slope from the rate cache.
- The event loop has one transport slot (`event_loop::medium`, an enum over this crate's media, boxed for others) instead of each live medium's `Live<Device, Hub>` halves: a live handover's steps are the medium's in the slot (`Transport::pause`, `let_go`, `take_back`, `switch`, the claim), and `medium::relink` puts another medium's halves in its place, from any medium to any other (CLT-44's tunnel to the hub now; the foundation for handing WS and UDP links over). The USB medium checks that an adopted link was on the interface and endpoints it opened.
- Live link handover to the ww hub on Linux (CLT-44): a direct holder asked to hand its device over (CLT-43's
  request) hands the hub its live link instead of releasing the device, when the hub's `wire_weaver_client` has the
  same minor version. The event loop pauses the link (OUT transfers sent, IN cancelled and reaped into the framer),
  sends a `LinkSnapshot` to `Adopt::prepare`, releases the interface keeping the device open, has the hub open it
  with `Adopt::commit` and goes on through a tunnel with the same seqs, requests in flight, streams and observed
  levels: no call fails, no `ConnectionEvent`, the device sees no reconnect. The hub refusing falls back to CLT-43;
  the hub going before it holds the device leaves the holder going on directly; the interface taken by another
  program in the gap ends the link as `HandedToHub` and reconnects through the hub. USB through nusb (Linux) and the
  simulated USB device; other media and OSes hand over by release and reopen, and so does a holder with
  `WW_LIVE_HANDOVER=off` (`hub::LIVE_HANDOVER_ENV`). On a real board: 17 ms median with 20 requests in flight, no
  call failed.
- `adopt` module (CLT-44): `LinkSnapshotOwned` (`encode`, `decode`, `check`, `MAX_SNAPSHOT_LEN`), `MediumOwned`,
  `FrameAtOwned`, `PartialOwned`, `TraitIdOwned`, `CLIENT_VERSION`, `same_minor`, `random_id`;
  `PreparedConnection::adopt(internal::Adopted, sink)` opens a device going on with an adopted link (the hub's side),
  the answers to the other program's requests in flight going to the forward sink from the first frame on.
- `usb_sim::UsbSimControl` for tests: `hold_claims`, `claims_waiting`, `claims_dropped` (a claim whose host went
  while it waited is never granted), `grab` / `ungrab` (another program holds the interface), `held`.
- Simulated USB device on a local socket (`usb_sim`, feature `local_socket`): `usb_sim::device` / `device_framed`
  serve one on a `ww_local_socket::Listener` for `ww_device::FramedTx` / `FramedRx` (`UsbSink`, `UsbSource`), hosts
  reach it with `ClientConfig::usb_sim_path` (holders key `usbsim:<path>`, the ww hub opens it under the same key).
  Unlike `in_process::usb_device` it outlives its hosts as a USB device does: one host holds the interface at a time,
  IN packets wait while nobody does, and the device's link doesn't notice a host releasing and another claiming, so a
  live link handover (CLT-44) can be tested across processes.
- `clock_sync` module (feature `clock_sync`, default; CLT-46): the code of `ww_clock_sync` (`ClockSync`, `Estimator`,
  `DeviceTime`, `HostClock`, `RateCache`, `Options`, `Status`, `steerer`) moved here, with `serves_host_sync(bundle)`
  and `rate_key(key)` from the hub. Every direct connection steers by itself: `ClientConfig::clock_sync(on)`,
  `ClientConfig::clock_sync_options(Options)`, `clock_sync::ENV` (`WW_CLOCK_SYNC`); `Commander::clock_sync()` gives a
  `ClockSteering` (`phase()`: `Starting`, `Steering`, `Paused`, `ThroughHub`, `Unsupported`, `Failed`; `status()`,
  `watch()`, `set_paused()`). Off while the connection goes through the ww hub (the hub steers), on again after a
  reconnect that reaches the device directly. The task holds the connection weakly, one round of calls at a time,
  so it never keeps it open. The rate cache is picked by the device's serial (USB, RTT), the steerer is the
  connection's `ClientMeta`.
- Polite handover to the ww hub (CLT-43): a program holding a device directly hands it to the hub when another
  program wants it, and goes on through the hub after a short gap. `ClientConfig::allow_handover(bool)`, by default on
  for client kinds `Cli`, `Notebook` and `Test`, off for `Gui`, `Service` and the rest, in effect where the holder can
  reconnect through the hub (`connect()`, `hub_reconnect` set, `HubMode` not `Direct`, feature `hub`). The holder
  listens on `<runtime>/ww/holders/<key>.sock` (user-only, its lock file names it: `handover = <path>`), lets go of the
  device on a `HandToHub` request and reconnects through the hub on the CLT-40 path:
  `ConnectionEvent::Disconnected { reason: GapReason::HandedToHub, .. }`, then `Reconnected`, streams resumed. One
  that doesn't allow it answers no with its client metadata. `connect()` (USB, RTT, `ipc_exclusive`) in every mode but
  `Direct`, and `hub::take`, ask a direct holder first when a hub runs or can start; a refusal fails naming the holder
  and its kind. Release and reopen; tested on Linux between two processes (gap ~5 ms on a simulated device).
- `ClientConfig::ipc_exclusive()`: a device on a local socket that takes one host at a time (a simulated USB device)
  is held like one: a lock file `ipc:<path>` (CLT-38, a second program is told who holds it), hub routing without the
  open counter (CLT-39) and polite handover (CLT-43). Off by default, so a process serving several connections stays
  reachable by all of them.
- `connect()` routes RTT probes through the hub too when the hub holds them, their holder hands them over, or in
  `HubMode::Prefer` / `Required` (the open counter still counts USB only).

- `hub::ensure_running(true)` replaces a running hub that is older than this program's own (registered by `ww_hub::main_if_hub()`, no process spawned to find out) under `hub.start.lock`: it starts itself with `hub::HANDOVER_ENV`, and the new hub takes over (SRV-30); a failure leaves the running hub in place. Only strictly newer replaces older, so it converges on the newest hub.
- The local socket preamble carries this program's `ww_link` and `ww_client_server` versions (SRV-30), and is sent again in the first layout to a hub that answers it doesn't read the second. A hub that doesn't serve them fails `connect()` with `Error::HubRefused { status: 4, .. }` naming both versions and the fix (rebuild with the hub's WireWeaver, or update the hub, or `WW_HUB=off` while it is stopped); routing doesn't fall back to a direct open then, and a reconnect gives up.
- Reconnect after a hub restart (CLT-40): a connection through the ww hub (routed by `connect()` or
  `ClientConfig::hub_device`) connects again by itself when its link goes: the hub exited, crashed, was killed,
  handed over to a newer one, or lent the device for a while. The client starts a hub if none runs (in `HubMode::Auto`
  as if `Prefer`), redoes link setup, resumes counted and reliable streams, observed levels and sinks
  (`resume_streams`), and tries with backoff (10 ms doubling to 1 s) until `ClientConfig::hub_reconnect(give_up)`
  without a link (`DEFAULT_HUB_GIVE_UP`, 60 s; time the device is lent doesn't count; `None` turns it off). Calls in
  flight fail with `Error::Disconnected`, as does every call until the link is back; none is sent again by itself.
  `Commander::connection_events()` tells the app: `ConnectionEvent::Disconnected { reason: GapReason, reconnecting }`,
  `AttemptFailed`, `Reconnected { gap, attempts, resumed }`, `GaveUp` (the waiting streams end). `GapReason`: `Lost`,
  `HubHandover`, `Lent` (`DisconnectReason::Other(1)` from the hub, preamble status 5: wait, don't start a hub),
  `Disconnect(reason)`. `Error::is_lent()`. Tested in `tests/hub_reconnect`.
- A device through the user's own hub (`hub_device(key)`, no path) starts the hub when none runs (feature `hub`),
  except with `HubMode::Direct`.

- `hub::Exclusive` (SRV-32, feature `hub`): `take(key, meta, purpose)` claims the whole device through the user's hub when it holds the device (`None` otherwise), with the `ClientMeta` of the program's device connection, `release()`; `hub::Lend::take(key, purpose)` has the hub lend the device to a program outside it; `take_at` of both for a hub at another socket; `hub::describe_claim`.
- Hub routing in `connect()` (CLT-39), feature `hub`: `ClientConfig::hub(HubMode)` (`WW_HUB` when not set: `auto`, `prefer`, `required`, `off`). `Auto`, the default, opens a USB device directly unless the hub already holds it (its registry says so) or the device was opened often lately: the open counter in `<runtime dir>/ww/opens/<key>` trips at 3 opens within 60 s (`ClientConfig::hub_opens(OpenCounter)`, `WW_HUB_OPENS=N/T`), a shell-launched client (kind `Cli`) counting 1, other kinds 1/4. `Prefer` goes through the hub, started if needed, and directly when none can start or it can't serve the device; `Required` fails instead; `Direct` never uses it and says so when the hub holds the device. Without the feature every mode but `Required` connects directly. `connect_blocking()` routes on a multi-thread tokio runtime only.
- `hub::ensure_running(start)`: the user's hub socket once the hub answers there; with `start`, a hub is started under `hub.start.lock` when none holds `hub.lock` (two programs starting at once get one hub), a stale socket file removed, the newest hub executable started detached (`WW_HUB_EXE`; else this program if `ww_hub::main_if_hub()` registered it, `ww` next to it, `ww` on `PATH`, each asked `--hub-version`), and its socket polled with the preamble for 2 s (no inherited pipe, the same on every OS). The hub's stderr goes to `<runtime dir>/ww/hub.log`. `hub::candidates()`, `hub_running()`, `register_self_hosting()`, `record_open()`, `take(key)` (`ww hub take`), `key_of(&DeviceInfo)`.
- `hub::register_self_hosting_with(version, exe, args)` (TOOL-18): a self-host that isn't the current executable run with no arguments, e.g. `wire_weaver_py` registers `sys.executable`, `["-m", "wire_weaver.hub"]`, since a bare Python interpreter doesn't serve the hub. `Candidate` carries the `args` to start it with, passed to both the `--hub-version` check and the detached spawn.
- `hub::HubClient`, the typed client of `ww_hub_api`, moved here from `ww_hub` (which re-exports it), so `connect()` can ask the hub's registry.
- Holder lock files (CLT-38) carry the client's metadata (CLT-41): `kind`, `user`, `host`, `label`, `purpose`, `instance_id` lines, and `program` from the meta; `Holder` has these fields (empty when an older program wrote the file), shows them in busy errors, and `holders::claim_with(key, mode, meta)` writes them. Busy errors end with how to share the device through the hub.
- Forwarding for the ww hub (SRV-29): `Command::Forward { bytes, tag, timeout }` sends a request serialized elsewhere as it is (seq placeholder filled in, no `GlobalFull` retry), `Command::ForwardSink { sink }` hands every answer to it raw to a `ForwardSink` (a trait called on the event loop's receive task; `UnboundedSender<Forwarded>` implements it) as `Forwarded::Reply { tag, event, last }` (stream data under the request's seq included, the last answer frees the seq; `Forwarded::Failed` on a timeout, a refused or lost request), events with seq 0 as `Forwarded::Event` and loopback echoes as `Forwarded::Loopback`, instead of to the client's own streams and observers; `Command::ForwardLoopback` sends a link `Loopback` message as it is, `Command::ForwardFlush` sends what was forwarded so far now (the hub mirrors its clients' flushes; forwarded messages wait for it, 1 ms at most, instead of going out on an idle moment between them). `Forwarded`, `ForwardSink` are in `internal`.
- `DeviceApiInfo::accumulation_time`: the device's accumulation window from its `DeviceInfo` (new pub field).
- `ClientConfig::hub_device(key)` / `hub_device_at(path, key)`: a device through the ww hub's tunnel (SRV-29). `ClientConfig::holder_mode(Mode)`: how the lock files (CLT-38) record this client's USB and RTT devices, `Mode::Hub` for the hub's own connections.
- `decode_introspection(bytes)`: a device's introspection bytes as an `ApiBundleOwned`, with the API snapshots it leaves out put back and generics resolved, as `introspect()` does (the ww hub reads claims from it, SRV-34).
- `ClientConfig::hub_api()` / `hub_api_at(path)`: a client of the ww hub's own API (SRV-28) instead of a device.
- Local socket transport (TR-16), feature `local_socket`: `ClientConfig::ipc_path(path)` connects to a device served by another process on the same PC, over a Unix socket or a Windows named pipe (`ww_local_socket`), user-only on both ends. `local_socket::device::device_medium()` is the matching `ww_device::Server` medium. Selecting IPC without the feature is now an error instead of being skipped.
- `holders` module (CLT-38), always on: before claiming a USB interface or RTT probe, an exclusive
  `std::fs::File::try_lock` is taken on `<runtime dir>/ww/holders/<key>.lock` (`key_for`, `claim`, `holder_of`,
  `list`), content written in extensible `key = value` lines (pid, program, exe, `mode` direct/hub, since, ww
  version). A crash releases the OS lock immediately, independent of the file's (possibly stale) content, which
  `holder_of`/`list` never trust on its own. `usb::connect` and `rtt::event_loop` claim before opening the device
  and name the holder in their busy errors; without a lock file, Linux falls back to scanning `/proc/*/fd` for the
  device node (`holder_of_usb_device`).
- `ClientConfig::client_meta(ClientMeta)` / `no_client_meta()` and the `client_meta` module (CLT-41): who this client is, sent to the device in `LinkSetup`. `ClientMeta` has builders for program, app version, label, kind (`ClientKind`), purpose, user, host and pid; whatever is not set is found by the library (executable name, pid, `$USER`, host name, kind `Cli` when the parent process is a shell, else `Unknown`; `/proc` on Linux, `libc` on macOS, `windows-sys` on Windows). One random instance id per `ClientMeta`, shared by every connection made from clones of the config. A device with a small receive buffer gets a shortened form or none; the connection never fails because of it. `Command::Connect` has the new field `client_meta`.

- `PreparedCall::send()` → `PendingCall`, `reply()` later: requests leave in the order they are sent whatever order
  their replies are awaited in, for calls kept in flight (pipelined `ww_dfu::Stage` steps, CLT-33).
- Per-medium framing (TR-15): USB packets without the split-message CRC-16 and without a prefix by default; the USB transport reads the framing from the device's interface protocol and uses `ww_link::UsbSeqFraming` (a frame counter, as a diagnostic) when the device says so. UDP datagrams start with a `SeqPrefix` frame counter and carry a CRC-32 on every message (`ww_link::UdpFraming`): duplicated, late and previous-session datagrams are dropped, lost ones counted. Wire change, see `ww_link`. `in_process::usb_device_framed::<F>()` simulates a USB device with framing `F`.
- `ww stats` / the tap (TR-15): the reassembly walker reads frame prefixes (`FrameOutcome::prefix`, `prefix_report`) and checks them as `FramedRx` does; `DirStats::prefix` (`PrefixCounts`: lost, duplicate, late, previous session, too short, resynced, new sessions) and `prefix_bytes` show in the report; UDP's CRC-32 and the prefix are decoded.
- `follow::stm32_dfu_update_with` takes its opener as `AsyncFn` and retries it for the new `Timeouts::open` (3 s); `Timeouts` has the new field (CLT-34).
- `follow::stm32_dfu_update()` (feature `stm32_dfu`) and `stm32_dfu_update_with()`: after a firmware rebooted into the STM32 system bootloader (ROM DFU), wait for it under the same serial number, erase, write and verify an image over DfuSe, jump to flash and wait for the firmware to come back (CLT-34). `Follow::back_in_stm32_dfu`, `Found::Stm32Dfu`, `follow::is_stm32_dfu`, `follow::stm32_serial`, `FollowError::Stm32Dfu`; the `ww_stm32_dfu` re-export with the feature.
- Compressed counted streams (API-55): the host offers LZ4 when it opens or resumes a counted stream and decodes the events before they are queued (typed, dynamic and Python clients alike, with `ww_lz4::Decoder`); events after a link loss that can't be decoded until the device's next codec restart come out as one `Gap { cause: Link }` and count in `StreamStats::lost_codec`; `StreamStats::codec_bytes_in` / `codec_bytes_out` say what compression saved. `ClientConfig::stream_compression(false)`, `Commander::set_stream_compression` and `PreparedStreamOpen::compression(false)` turn the offer off.
- `evolution::compare` (`ww api check`) reports a trait's `ww_global` id changed or gone as breaking, an id assigned as compatible; `evolution::diff` (`ww api diff`) lists it as a `ww_global id` change (API-20, EVO-5).
- The tap decoder and `envelope::explain_request` name a `PathKind::GlobalCompact` path through the `ww_global` registry and decode the call from the trait's snapshot like a `GlobalFull` one (API-20); `envelope::compact_trait_name` gives the crate version and trait name of a compact id, or why it names none (unknown id, a crate, retired).
- Global trait calls go out with the trait's `ww_global` id (`PathKind::GlobalCompact`, API-20) whenever the registry has one (every `ww_stdlib` trait), also when asked for with `GlobalFull`: 2 bytes and up instead of the crate name. A device built before the trait had an id answers `TraitNotFound`; the event loop then sends the same request again with `GlobalFull`, and sends that trait version's later requests that way for the rest of the connection. The internal, always empty `gid_map` is gone.
- The tap decoder and `envelope` (TOOL-9, TOOL-14): `explain_request` / `explain_event` take the device API as an `Option` and explain requests through `GlobalFull` paths from the snapshots (`envelope::global_trait`), `explain_reply` (an `Observe`'s answer is `ObserveGranted`, not a property), `PropertyUpdate` data read by the level's `+observe` properties (`DynResource::observe_schema`), `Envelope::types` (the types of the payload values, to show units) and `Envelope::resource`. `Decoder::add_bundle` and describe blocks take a device's bundle as it was sent, snapshot-known traits are put back.
- `ClientConfig::max_message_len(bytes)` (CLT-55): the longest message this host takes, sent to the device in link setup instead of the fixed 16 KiB (`DEFAULT_MAX_MESSAGE_LEN`, now public), with every transport's receive buffers sized for it. The link's limit is the smaller of the host's and the device's, both ways: a longer request is refused before it is sent, a longer reply is refused by the device, and either fails with `Error::MessageTooBig`, whose message names the length, both limits and which side set the link's (`request of 20000 bytes is over the link's message limit of 1024 bytes, set by the device (device 1024 from its DeviceInfo, host 16384 from ClientConfig::max_message_len)`). `DeviceApiInfo::message_limit()` and `MessageLimit` (`agreed()`, `set_by()`) give the numbers. Before, an over-limit request failed with `Other("request exceeds device max message length")` and an over-limit reply was dropped by the device, so the call timed out.
- A global trait path resolved on the host (SRV-53) finds a `ww_stdlib` trait by its crate's wire line (EVO-26): the requested crate's wire version from its embedded snapshot against the device's from its introspection data, so a device built with another crate major on the same line still answers. Crate versions decide when either wire version is unknown. A device resolving a global path itself (no introspection data) still matches crate versions (EVO-29).
- `DeviceApiInfo` has a new field `generations: ww_link::Generations` (EVO-34), this build's hello generations (EVO-23): matches the device's, or link setup (or the hub, for an adopted link) would have refused the connection. Struct literals of `DeviceApiInfo` add it. `tap::session_wire_version(&SessionOwned)` decodes a tapped session's `DeviceInfo` bytes for its wire version, once link is set up.

### Fixes

- Every request waited ~1 ms on the host before it left (CLT-37): the device's accumulation window (250 µs on USB HS) was slept out with a tokio timer, which counts whole milliseconds. A window under 1 ms now ends as soon as the tx task has nothing else waiting. On a B135 over USB HS: a call 1.3 ms → 0.17 ms median.

### Breaking

- Link setup token (TR-15): every connection sends a random non-zero token in `GetDeviceInfo` and `LinkSetup` and drops every message until the `DeviceInfo` carrying it (and a `LinkReady` with another one), so an answer still in the device's buffers from a previous session (a `DeviceInfo`, the rest of a split message) is never taken for the new session; tested end to end (`previous_session_leftovers_are_dropped`). A device without the token, or with an incompatible `dev_link_version`, fails the connection with the new `Error::IncompatibleLinkVersion { device, host }` instead of timing out.
- `StreamStats` has `lost_codec`, `codec_bytes_in` and `codec_bytes_out` (API-55): code building it by hand adds them. `RequestKind::StreamOpen` carries `codecs` (a wire change, see `ww_client_server`).
- `Sink` of a credit sink runs on `ww_stream::sink::SinkTx` (API-34): it opens with `StreamOpen` and a session it names (random), waits for the answer, writes `SinkWrite` / `SinkWriteUnits`, takes `Ack` / `Resend` and opens its session again when the device answers `Close`; it needs a device with the same change. Positions count units: `credit_progress()` returns units (one per value, the bytes of a byte sink's payload), no longer bytes. A device that lost the session (a reboot) fails the call with the new `StreamError::SinkSessionLost { device_at, acked }` (`SinkAhead` for a device ahead of what was sent). `client::credit` (`CreditTx`) is gone, `CreditConfig` is in `client::sink` (still re-exported at the root).

- `Command::Connect` has a `tap: Option<ww_tap::Recorder>` field (None: the default recorder); code building it by hand adds `tap: None`. `TraceEvent` / `Command::RegisterTracer` work as before, now an adapter over the tap's message and link event records, so events arrive batched (at most the recorder's flush time, 10 ms, later).
* The compatibility check no longer knows `Delta` / `DeltaOfDelta` / `XorFloat` (removed from ww_self); a
  `Series<T>`'s codecs are picked per column when writing and are not part of its type, only `T` is compared.
- One rule for every device time the client gives out: `StreamEvent::Item::t` of every
  positioned stream (heads too, not only batch items), `BatchItem::t` and `Observed::t` / `Sample::t` come unwrapped
  whatever prefix and storage the device sends (`U32` µs, `U16` ms, ..; it may change them on the way): a `U64` in
  the same prefix that counts on across wraps, through `ww_si::Unwrapper` without an anchor. Heads of plain counted
  and reliable streams came as the device sent them before, and only `U32` µs was unwrapped elsewhere. Each stream
  handle (each half of a split) and each observe level counts on its own; the count starts over after a disconnect
  and at a new clock epoch in a head's `ext`. `U64` and float times stay as they are.
- **Breaking:** the `rtt` feature's `probe-rs` dependency no longer enables `cmsisdap_v1`: CMSIS-DAP v1
  (HID-based) debug probes are no longer supported over RTT, only v2 (bulk, no `hidapi`/libusb HID binding pulled
  in). CMSIS-DAP v2 and other probe-rs-supported probes (ST-Link, J-Link, ...) are unaffected.

### Fixes

- `disconnect().keep_streams()` could end the kept streams and sinks (`StreamError::Closed`) when the device closed the medium right after the `Disconnect`: the rx half of the event loop took the transport error before tx's word to keep the streams. It now takes in everything tx said first, as it does for a received message.

### Features

- The evolution checker (`ww api check`) classifies `#[optional]` changes (API-16, API-54): making an item or `ww_impl!` optional, or putting it into a group, is compatible; making it required again or moving it to another group (or out of its group) is breaking, since servers leaving it out stop compiling. See `docs/evolution/rules.md#optional-items`.
- `Commander::reconnect()` (EX-10, first part): connects again after `disconnect().keep_streams()` through the transport and device selection the Commander was connected with, on the same command channel, then `resume_streams()` (returns its count): the handles of streams, sinks and observers made from the Commander go on. Works for every transport (USB, in-process, RTT, WebSocket, UDP) of a client made by `connect()`; an error when it is still connected, the device isn't there (it can be tried again), or its API differs from before. `connect_keep_trying` and the UI feedback are still to come.
- Credit sinks resume (API-34): `Sink::cursor()` (the session and the units the device accepted, to save with the program's own progress), `Sink::resume(cursor)` (`_blocking`) continues a session after a restart of the host program and returns where the device is, at or after the cursor's position; `DynSink::cursor` / `resume` / `open_session`. Sinks live on through `disconnect().keep_streams()`: `Commander::resume_streams()` registers them on the new connection and opens a credit sink's session again from where the device is, the handle sends what wasn't acknowledged and goes on (nothing repeated, nothing lost); a call while the link is down waits for the resume. A device that lost the session meanwhile (a reboot) is reported by the sink's next call as `StreamError::SinkSessionLost`, `resume_streams()` doesn't count it. `StreamError::NotCreditSink` for a resume of a plain sink.
- Credit sinks (API-34): `Sink::send_units(value, units)` (`_blocking`, `try_send_units`) for a value of other than one unit, `Sink::open_session(session)` (`_blocking`) opens a session user code names (the device continues where it is in that session); `StreamError::BadUnits` for 0 or more than `MAX_WINDOW` units. `DynSink::send_units` (`_blocking`); `DynSink::send` counts one unit per typed value and the bytes of a byte sink's payload, as the typed client does.

- `Error::RemoteError` prints the device's error with its site (SRV-22): `Remote device returned Unimplemented at item site 2 (handler)` instead of the `Debug` of `ErrorOwned`.
- Link tap on the host (TR-14): every client event loop records its link into a `ww_tap::Recorder`, the process-wide `tap::default_recorder()` unless `ClientConfig::tap(recorder)` names one. Transports give the `Session` (medium, framer, frame size, peer) and their frames (USB packets, UDP datagrams, RTT chunks, simulated USB packets), the event loop the messages both ways and the link events (`Connected`, `LinkReady` with the device's `DeviceInfo`, `Disconnected`, `Error`); nothing is copied while nobody subscribes. `wire_weaver_client::tap` re-exports what a consumer needs, `ww_tap` and `ww_tape` are re-exported.
- Tap decoder (TR-14): `tap::Decoder` turns `ww_tape` blocks, live from a `Recorder` or read back from a capture, into `tap::Decoded` frames, messages and link events: every frame walked into its pieces (`ww_framer::pieces`) and reassembled with the framer's rules, so a message knows the frame bytes it was built from (`MessageInfo::frames`) and a frame its pieces and messages (`FrameInfo::outcome`); every reassembled message checked against the transport's record (`Check::Mismatch` is a framer bug); data messages read as requests and events (`ApiInfo`, explained with `envelope::explain_request` / `explain_event` when the device's bundle is known from the capture or the local cache), replies paired with their request by seq, so a return value is explained by its method; `tap::Stats` per link and direction (frames, bytes, fill, overhead, messages per frame, split messages, dropped pieces and partial messages, frame gaps, mismatches, message-to-frame latency, link message kinds, requests with reply times, events), `Stats::report`. Stream media (RTT) are reassembled across chunks. `Decoder::link_api(link)` gives a link's device API once found; a bundle that comes after a link's first data message (a describe block added later) is still used for the messages after it.
- Batched observe in the typed client (API-39): `observe_<name>(mode)` of a `+observe+batched` property gives one
  `Observed` per sample, each with its own device time (unwrapped by the level's device time, the same for every
  observer), whether the device sends one value or a batch; `Commander::prepare_observe_samples`,
  `observe::Extract`, `observe::BatchedOwned` re-exported. The samples of an update share its `sample_times`
  (API-49): a level unwraps them like `t`, a level observer gets them as `Observed::sample_times` (pairs with
  `BatchedOwned::into_samples`), `LevelUpdate::update_latest` takes them; an update whose samples and times don't
  match is malformed (a warning, its samples left out). Compat checks compare the property's `batched` form.

- Batched observe in the dynamic client (API-39): `DynObserver` decodes `Batched` slots of `+batched` properties
  from introspection alone, `DynObserved::samples` (`DynSamples`: name, every sample with its device time from the
  update's `sample_times`, unwrapped by the level as for typed observers; a count mismatch is an error), the newest sample in `DynObserved::values`.
  `DynResource::batched_properties()` lists the level's `+batched` properties.

- `observe::samples(max_age)` / `samples_every(every, max_age)` (API-39): `ObserveMode::Samples` for
  `+observe+batched` properties. Observers of one level merge into `Samples` when any of them asks for it (the
  finest grid, the shortest age any of them waits for).

- Batched streams (API-41): `PositionedStream` and `Stream` of a batched stream give one item per entry of a batch
  (one unit each, its own device time, `u32` µs unwrapped), leaving out the items a resend repeats;
  `recv_batch` / `recv_batch_blocking` give whole batches (`Batch`, `BatchItem`). `PreparedStreamOpen::max_age`
  asks how old a batch may get on the device (asked again on a resume), `PreparedStreamOpen::batched` with
  `unpack_timed` / `unpack_untimed` (used by generated code). `StreamHandle` has an `Item` type.
- Batched streams in the dynamic client (API-41): `DynPositionedStream` and `DynStream` give one `ValueOwned` item
  per entry of a batch, decoded dynamically from `StreamFnRef::batch_item_ty` / `wire_item_ty()` (`ww_self`'s
  `Series`/struct decoder, no generated code involved), with their own device time (`DynQuantity::from_value` reads
  the batch item's `t` field); `recv_batch` / `recv_batch_blocking` on both give whole batches, same shape as the
  typed handles'. `Stream::try_recv_any` (non-blocking variant of `recv_any`), for `DynStream::try_recv` to see a
  reconnect without going through `recv`/`recv_blocking`.

- `quantity` shows `ww_si::AnyQuantity` values (STD-37) like typed quantities: `DynQuantity::from_value` reads the
  unit from the value (`DynUnit::from_si_expr`, a named ww_si unit becomes the same `DynUnit::Known` as the typed
  quantity's), `to_value` writes any quantity whose unit has a dimension into an `AnyQuantity`
  (`DynUnit::to_si_expr`), `is_any_quantity`, and `is_quantity` covers both. New `DynUnit::Named` (a device's own
  unit with its dimension and scale) and `DynUnit::Pow`. `DynUnit` and `DynQuantity` are shown and converted by
  `ww_si::tree`, the code of the typed `Display`, instead of a copy of it; `MAX_UNIT_DEPTH` is `ww_si`'s.

- The `picoboot` feature's `ww_picoboot` now also enables its `elf` feature (CLT-21): `ww_picoboot::Image::from_elf`
  is usable from `follow::rp2_update()` and `ww bootsel flash` without an extra feature flag.

### Fixes

- `tap::Decoder` (TR-14): a block's records are decoded in time order (a block stores them track by track, so a reply came before its request and was not paired with it), and the new `DecoderConfig::frames` (default `true`; `false` when the recorder gave messages only) gives a framed link's tx messages out at once instead of `link_wait_ns` (200 ms) later, when no frames are coming to match them. A `DecoderConfig { .. }` written out in full adds `frames`.

- A credit sink's `flush()` after a resume (or a `Resend`) no longer waits a query interval (1 s by default) for the answer: once the items sent again are out, the sink asks where the device is, since the device acknowledges only every threshold bytes. Found on the Donguru (TEST-26): about half of the reconnects with a full window in flight stalled for 1 s.
- A property observer keeps the `missed` of updates without its property (one that carries only the count, API-39)
  and gives it with its next value, instead of dropping it.

- Drop the unused `cfg-if` and `rand` dependencies (cargo-machete).
- Positioned streams (API-47): an item the device sends again from inside it (a resend, or a resume from a cursor
  confirmed in the middle of a multi-unit item) is no longer dropped as a duplicate or reported as lost:
  `StreamEvent::Item` gives it with `pos` and `units` of the units new to the host, the value is the whole item.
- Counted streams: units dropped because the host queue was full are reported when the stream is disconnected or
  opened again, not left pending; after a device reboot (a new session, positions from 0) the next dropped item
  made the host panic on an underflow (debug builds) or report a gap of about 2⁶⁴ units.

- The compatibility check names an in-line type by its module path, as a skipped one is named: `units::Volt` on one
  side and the same marker left out on the other were reported as `ww_si::units::Volt vs ww_si::Volt` (API-46,
  STD-38).
- Self-referential types (API-44): the compatibility check (`ApiCompat`, the evolution check) remembers the struct and
  enum definitions it compared also when one side writes them out further than the other (a device can), and gives
  up past a depth bound; before, such a pair of types recursed until the stack overflowed.

### Removed

- The iceoryx2 USB packet tracer (`usb::tracing`, feature `usb-tracing`, built but not wired since 558256e1) and the
  `iceoryx2` / `iceoryx2-bb-container` dependencies; the link tap (`ww_tap`) takes its place. The unused `ipc`
  feature is gone too, a local-socket transport brings its own. Builds that turned on
  `usb-tracing` or `ipc` drop the feature.

### Breaking

- `Series<T>` (SW-60, CLT-29): dynamic clients read it (`DynResource` values are a `Vec` of items), the
  compatibility check compares a `Series` as a `Vec` of the same item type. A cached bundle in `~/.wire_weaver/` that
  doesn't read in this ww_self format is downloaded and written again. Needs a device built with the same ww_self.
- Introspection data is checked and its generic types instantiated after known definitions are put back
  (`ww_self::generics::prepare`, API-43): malformed data from a device is an error (`Introspect::get` and friends,
  connecting logs it and goes on without the device's API), `IntrospectBundle::from_sent` returns a `Result`. Needs a
  device built with the same ww_self (0.3): the introspection format changed.

- **Breaking:** credit sinks count positions in `u64` and send them modulo 2^28 (API-42): a session has no size
  limit any more (it failed at 4 GiB, "open it again"). `Sink::credit_progress()` and `DynSink::credit_progress()`
  return `Option<(u64, u64)>`. The host never has more than `ww_client_server::credit::MAX_WINDOW` (64 MiB) in
  flight, whatever the device grants. A session over 256 MiB needs a device with the same change.

- `Command::Connect` has a new field `link_setup_timeout_ms: Option<NonZeroU32>` (CLT-30): set `None` to use the
  transport's default. Link setup now gives a device a timeout per transport (USB, UDP, WebSocket 1 s, in-process 250
  ms, RTT 10 s) instead of 250 ms for all, with growing pauses between the retries of `GetDeviceInfo`.

- New `picoboot` feature (off by default, CLT-21): `follow::rp2_update()` and the `ww_picoboot` re-export now need it.
  Previously they came with the `usb` feature (on by default), so every host app that just talks WireWeaver over USB
  also pulled in PICOBOOT (`ww_picoboot`, `nusb`-backed RP2040 / RP2350 boot ROM flashing). `follow::rp2_update_with()`,
  `Follow`, `Bus` and `Found` are unaffected — they don't need `ww_picoboot`'s `usb` feature, which is what
  `tests/follow_reboot` relies on to test CLT-21 against a simulated device without it.
- `ww_picoboot` moved out of this workspace into its own repo, [picoboot_host](https://github.com/vhrdtech/picoboot_host);
  the dependency is unchanged on this side (still `ww_picoboot` in source), only where it comes from.
- `Stream::open()` / `open_blocking()` are gone: a stream is opened by its generated call (API-31),
  `client.<name>().call().await` returns it. For `stream!` (`()` result) opening returns the stream itself, not
  `((), stream)`. `DynResource::stream()` opens plain streams with `StreamOpen`; `DynStream::open()` is gone. Stream
  functions and counted / reliable streams in the API model are `ApiItemKind::StreamFn`: the compatibility check
  compares their delivery, item type, arguments and result, the API diff prints them as `#[stream(T, kind)] fn`.
- The raw stream event `StreamEvent` (`Data` / `Sideband` / `Connected` / `Disconnected`, from `Sink::recv_any` and
  in `StreamError::UnexpectedEvent`) is now `RawStreamEvent`; `StreamEvent<T>` is the event of a counted or reliable
  stream (CLT-23). Code that named it: rename. It has a new variant, `Dropped { events, bytes }` (also in
  `TypedStreamEvent`): exhaustive matches need an arm for it.
- Per-stream queues are bounded (CLT-23): a plain stream (or a property observer) that isn't read for a while
  drops the newest data beyond `ClientConfig::stream_queue_bytes` (4 MiB by default) instead of growing the host's
  memory without limit; `Stream::dropped()` counts them, `recv_any()` reports them once as `Dropped`, `recv()` skips
  that report. Introspection data is never dropped.

- `Error` has a new variant, `Unsupported { what, reason }` (CLT-28), and `internal::Command` one, `ObserveRoute`:
  exhaustive matches need an arm for them.
- `Commander::resume_streams()` also subscribes observed trait levels again (CLT-28) and counts them in its result.

- `TestProgress::SpeedReport` (`internal`) has two more fields, `lost_count` and `data_corrupted_count` (`rx_speed`
  only): code that destructures it adds them or `..`.

### Features

- `quantity` module (CLT-31): `ww_si::Quantity<U>` values (ww_si 0.2 and later) recognized from introspection data
  alone. `DynQuantity::from_value(value, ty, bundle)` gives prefix, number and unit, `Display` writes it as `ww_si`
  does (`3300 mV`, `{:#}` `3.3 V`), `to_f64`, `to_si_f64`; `DynUnit` is a named unit of `ww_si::units` (found with
  `units::by_name`: symbol, `dim()`, `factor()`), a `Per` / `Times` tree of them (`N·m/(rad/s)`), or a marker `ww_si`
  doesn't know, by its name and docs (`Unknown`); `unit_of`, `is_quantity`, `DynUnit::from_expr`.
- Generic types (API-43): the dynamic client reads and writes instances of generic types as concrete types;
  compatibility checks compare instances of definitions neither side knows by definition and arguments; the
  evolution check (`ww api check`) compares parameters by position and kind (renaming one is no change). `compare`
  ignores the ww_self version a snapshot was saved with.

- `ClientConfig::link_setup_timeout(Duration)` (CLT-30): how long to wait for a device to answer during link setup,
  overriding the transport's default. Connecting over RTT through a J-Link failed most of the time with the old 250 ms.

- `Observed::t` and `Sample::t` of observers: device microseconds sent as a wrapping `u32` (`Second { Micro, U32 }`,
  what `ww_stream::observe` sends) come unwrapped, as a `u64` that counts on across the 71.6 minute wraps, per
  level and connection.
- Observing properties (CLT-28), module `observe`: `Commander::prepare_observe(path, cfg, extract)` (what the
  generated `observe(cfg)` and `observe_<name>(mode)` call) gives a `PreparedObserve` (`.budget(..)`,
  `.queue_bytes(..)`, `.subscribe()` / `.subscribe_blocking()`) and an `Observer<U, T>`: `recv()`, `recv_blocking()`,
  `try_recv()` give `Observed { value, t, missed, received }`, `recv_event()` also `ObserveEvent::Disconnected`,
  `Resumed`, `Dropped`; `granted()` is what the device applies to the level (`Granted { modes, budget, refused }`),
  `configure(..)` / `configure_with_budget(..)` change what this observer asks for, `with_latest(..)` / `latest()`
  read the level's latest-value cache (`Sample { value, received, t }`). `EventKind::PropertyUpdate` is routed by the
  level's path. All observers of a level share one device subscription, `ObserveConfig::merge` of their settings
  (shortest on-change interval and period per property, biggest budget), sent again when one comes, changes or goes,
  `Off` after the last one. Observers outlive `disconnect().keep_streams()`, a link that goes down for good ends
  them. A device whose API model is `ww_client_server` before 0.2 gives `Error::Unsupported`. Helpers `on_change`,
  `periodic`, `on_change_or_beat` from a `Duration`; traits `LevelUpdate` / `LevelConfig` implemented by generated
  code.
- `DynResource::observe()` / `observe_blocking()` (TOOL-11): observes a trait level's `+observe` properties
  without generated code, by resource index (`observable_properties()` lists them with their type), reusing the
  CLT-28 event-loop routing and subscription sharing through a schema-less `DynUpdate`/`DynConfig` pair instead of
  a generated `<Trait>Update`/`<Trait>Observe`. `DynObserver` (`recv()`, `recv_blocking()`, `try_recv()`,
  `granted()`, `configure()` / `configure_blocking()`, `dropped()`) decodes each `PropertyUpdate` into its present
  properties, by name, from the level's introspection alone (`ww_self::ValueOwned::des_shrink_wrap_field_dyn`
  through the new `OptionAnyVecIter::read_slot_with`), the same bytes a generated client's sparse `<Trait>Update`
  would decode.
- `internal::TraceEvent` is exported, what a tracer registered with `Command::RegisterTracer` receives.
- Generalized multi-request client API (CLT-15): `MultiRead`/`MultiCall`/`MultiWrite` (`client::multi`) are now
  implemented for tuples of 2 to 8 `PreparedRead`/`PreparedCall`/`PreparedWrite` at any depth (previously
  `MultiRead` only, 2-tuple, root level), e.g. `(client.read_x(), client.pin(3).read_mode()).multi_read().await`.
  `client::multi::{read_array, call_array, write_array}` (+ `_blocking`) do the same across an array's indices,
  taking a `MultiIndexOwned` selector (`Range`/`List`/`Mask32`, sent as given) and the existing generated
  per-index accessor as a closure, e.g. `read_array(MultiIndexOwned::Range(UNib32(0)..UNib32(4)), |i|
  client.pin(i).read_mode())`. `MultiArgs::Same`/`Different` is picked automatically by comparing each item's
  serialized bytes. `DynResource` (dynamic client) gets the same through `multi_read`/`multi_call`/`multi_write`.

- `Command::LoopbackTest` works again (TOOL-10): it answered with `FatalError` since the sans-IO event loop. The test
  is a state machine on the tx core (`event_loop/core/loopback.rs`), driven by time and by the `Loopback` echoes rx
  forwards: round trips (`repeat = 1`, one at a time, lost after 500 ms without an echo, corrupted when the
  self-checking data doesn't match), host → device speed (`repeat = 0`, with an echoed marker every 32 messages and
  at most 2 in flight, so a slow device holds the host back on any transport), device → host speed (`repeat = 64`
  requests, at most 2 in flight). Each stage runs `test_duration`; `packet_size` is the link message size, capped to
  what both sides accept, which is also the default. Other requests wait until the test is over; the test fails
  after 3 reply timeouts in a row or when the link goes down, and `progress_tx` is dropped when it ends.
  Its tunables (echo timeout, marker interval and markers in flight, batch size and batches in flight, timeouts in a
  row before giving up) are `Command::LoopbackTest::params`, a `LoopbackParams` (in `internal`) whose `Default`
  has the values above. Before a timer, the tx task now feeds what rx sent meanwhile: a half-duplex device that writes many
  replies blocks host writes for longer than the echo timeout, and the test stalled with 8 batches in flight on a
  full-speed board. A stall says what was in flight and how much was received.

- `const` items are read once per connection (API-36): `Commander::prepare_const_read()` (used by generated clients)
  and `DynResource::read()` / `read_blocking()` on a const keep the value and answer later reads, async, blocking
  and promises, without a request. The cache is shared by a `Commander`'s clones, dropped by `disconnect()` and
  `Commander::clear_const_cache()`; errors are not kept.
- Counted and reliable streams on the host (CLT-23, API-30), see `docs/api/stream_reliability.md`:
  `Commander::prepare_stream_open::<R, S>(path, delivery, args)` opens any stream by calling its stream function
  (`RequestKind::StreamOpen`), `prepare_stream_resume(path, delivery, cursor)` resumes one; `PreparedStreamOpen`
  (`call()` / `blocking_call()`, `with_timeout`, `ack_mode`, `window`, `queue_bytes`) returns the function's result
  with the handle (`StreamOpenResult`: the handle alone, or `Result<(A, S), E>`). `PositionedStream<T>`: `recv_event()` with
  `StreamEvent::Item { pos, units, t, run, value, .. }` / `Gap { at, units, cause, run }` / `Resumed` /
  `BackfillDone` / `Disconnected` / `Closed`, `recv()` for values only, blocking and `try_` variants, `split()` into
  the live and the backfill run, `cursor()`, `ack(pos)` (`AckMode::Explicit`), `stats()` (`StreamStats`), `close()`.
  The event loop runs each stream's `ww_stream::rx::Receiver`: positions, gaps by cause, duplicates, `Ack` and
  `ResendFrom` for reliable streams, the device's `Query`. `ClientConfig::stream_queue_bytes` bounds what a stream
  queues (`DEFAULT_STREAM_QUEUE_BYTES`, 4 MiB). After `disconnect().keep_streams()` the handles of counted and
  reliable streams wait instead of ending; `Commander::resume_streams()` (and `_blocking`) resumes every one of them
  from its cursor on the next connection (the reconnect itself is EX-10), the handle sees `Resumed` and goes on.
- Dynamic client: `DynResource::positioned_stream(cmd, args, ack_mode, resume)` (and `_blocking`) calls a counted
  or reliable stream function with its arguments (or resumes it) and gives `DynStreamOpen::Open { result, stream }`
  (a `DynPositionedStream`, `StreamEvent<ValueOwned>`) or `Rejected(err)`; `DynResource::delivery()`, `stream_fn()`;
  `seconds(&Second)` turns a device time into seconds.

- `Delta`, `DeltaOfDelta` and `XorFloat` in APIs (SW-50): the dynamic client reads and writes them as lists of
  numbers; the evolution checker (`ww api check`) and the connect-time check report another codec or element type,
  or a plain `Vec` instead, as breaking.
- Counted and reliable streams in introspection data (API-30): the compatibility check and API diffs know
  `ApiItemKind::PositionedStream` (a delivery kind that differs between client and device is incompatible), the
  dynamic client lists them as streams.
  dynamic client lists them as streams. Their events (`EventKind::StreamItem`) are dropped until CLT-23.
- Per-method error lists (API-32): a device returning an error outside a method's `#[errors(..)]` logs a `tracing`
  warning naming the method, the error and the list, in generated clients (`call()`, `blocking_call()`, promises,
  through `PreparedCall::with_error_list(ErrorList { .. })`) and in the dynamic client (and so Python).
  `set_strict_error_lists(true)` panics instead, for tests (`tests_common` turns it on). `ww api check` (`compare`)
  reports a list that changed as compatible, naming the entries added (old clients warn about them) and dropped;
  `diff` lists it as a `#[errors]` change.
- Error lists of stream functions and properties (API-32): `PreparedStreamOpen::with_error_list(ErrorList<E>, resource)`
  (on a stream function returning `Result<A, E>`) and `PreparedWrite::with_error_list(ErrorList<CallError<E>>)` (also
  for `write_promise()`), used by generated clients. The dynamic client (and so Python) checks a stream function's open
  error and a property's read and write errors. `ww api check` reports their changed lists as compatible, as for
  methods.
- `Error::is_unimplemented()`: the device has no implementation of an item without an error type (its handler
  returned `Unimplemented`, or `NotImplementedByDevice`). `CallError::device()` and `CallError::is_unimplemented()`.
  `OutcomeError` / `DecodeReply` tie an error type to how a reply is decoded (implemented for `Error` and
  `CallError`).
- Optional items a device leaves out (API-16, listed in its introspection data) fail locally with
  `Error::NotImplementedByDevice`, in generated clients and in the dynamic client (`DynResource::is_omitted()`); they
  are not reported among the incompatible resources after connecting.
- Follow a device across a reboot into other firmware (CLT-21), `follow` module: `Follow::gone()` / `back()` /
  `back_in_bootsel()` / `back_in_wire_weaver()` wait for the device with the same serial number to go away and come
  back as what is expected, on any `follow::Bus` (`UsbBus` for real devices); `Found` tells a WireWeaver device, an
  RP2040 / RP2350 boot ROM in BOOTSEL mode and anything else apart; a timeout lists what had the serial number then.
  `follow::rp2_update()` (`rp2_update_with()` on any bus and PICOBOOT IO) is the second half of an update in the
  RP2350 boot ROM: after `ww_dfu::BootControl::reboot(Updater)` it finds the BOOTSEL device by serial number, writes
  and verifies the image over PICOBOOT (`ww_picoboot`, re-exported), reboots it as `picotool load -x` does, and
  returns the firmware as it came back. `follow::rp2350_serial()` is the serial number a firmware reports so it can
  be followed (the chip id as the boot ROM shows it).
- Global trait calls on any device (CLT-10): `ClientConfig::traits_only()` connects without the user API check and
  without downloading the device's introspection, `DynClient::traits_only(|c| ..)` is a shortcut, and
  `DynClient::global_attachment(gid, trait_name)` gives an `Attachment` whose calls carry a global trait path the device
  resolves itself (API-20). A host built against a new API version can so reboot a device with an old one into its
  updater (`ww_dfu::BootControl`), or read its info traits. Absolute paths on such a connection fail with the new
  `Error::AbsolutePathInTraitsOnly`.
- Simulated USB for in-process devices: `in_process::usb_device(path, max_packet_size)` registers a device that
  speaks USB packets (`UsbSink` / `UsbSource`, wrapped in `ww_device::FramedTx` / `FramedRx` as real endpoints are),
  the host packs messages with the USB framer configuration of `ww_link`, exactly as over nusb. Connect with the same
  `ClientConfig::in_process_path()`. Used by the `ww_dfu` scenario tests.
- `MaxLen` bounds (SW-19) in compatibility checks: on connect a different bound is not an error (a longer value is
  rejected when it is sent); in `ww api check`, lowering or adding a bound is breaking and raising or removing one is
  compatible (`max length raised`). The dynamic client checks bounds of arguments and sink writes.
- `Sink::send_owned()` for sinks of owned types that hold a `Vec` or `String` (`FooOwned`, which implement
  `SerializeShrinkWrapOwned`, not `SerializeShrinkWrap`); `send()` could not send them.
- Credit sinks (`#[credit] sink!(..)`, API-28, `docs/api/streams.md`), credit counted in bytes: `Sink::send()` /
  `send_blocking()` / `send_owned()` wait until the device granted room for all bytes of the value (values are never
  split), fail with the new `StreamError::ItemTooBig` when a value is bigger than the device's receive buffer (the
  first credit after `Open`), `try_send()` / `try_send_bytes()` return `false` instead (for promise
  style code), `flush()` / `flush_blocking()` / `try_flush()` wait until the device accepted everything, lost writes
  are sent again from the device's position (go-back-N), `close()` flushes first. `CreditConfig` (query interval and
  stall timeout) via `Sink::set_credit_config()`, `Sink::credit_progress()` (bytes) for progress bars. `DynSink` speaks it
  too. `Commander::prepare_credit_sink()` / `_blocking()`.
- `Sink::send_blocking()` for typed sinks, `Sink::try_send()`, `send_owned_blocking()`, `try_send_owned()`; values are
  no longer limited to 1024 bytes.
- Compatibility checks (device vs host on connect, and `ww api` evolution checks) treat `sized` and `self_describing`
  as the same layout: a type can move between the two without being reported as breaking (SW-35).
- `Sink::recv_sideband()`, `recv_sideband_blocking()`, `try_recv_sideband()` and `recv_any()` / `recv_any_blocking()`:
  sideband events from the device (replies to `Sink::sideband()` and events it sends on its own) are no longer
  dropped.
- Generated clients have `observe_<property>()` / `observe_<property>_blocking()` for `ro` and `rw` properties: a
  `Stream` of property updates the device sends as stream data on the property's path.
- WebSocket transport (`ws` feature, replaces the outdated `wire_weaver_net_host` crate):
  `ClientConfig::websocket_url("ws://host:port/path")` connects through the regular `PreparedConnection` flow (link
  setup, version check, introspection, timeouts, streams), same as USB or RTT. Each `ww_link` message is one binary
  WebSocket message, `[kind: u8][payload ..]`, without `ww_framer`; messages are buffered until the event loop flushes
  and Nagle is off. Only plain `ws://` for now, no `wss://` and no discovery. Selecting WebSocket without the
  feature fails with an explicit error.
- UDP transport (`udp` feature, replaces the outdated `wire_weaver_udp_link` crate): `ClientConfig::udp_addr("host:port")`
  connects through the regular `PreparedConnection` flow, same as USB or WebSocket. One `ww_framer` frame per
  datagram with `ww_link`'s UDP framer configuration, at most `ww_link::UDP_MAX_DATAGRAM_LEN` (1452 B) sent, any size
  received. Nothing is retransmitted: lost requests time out, lost stream events are gone. If nothing listens on the
  device port, connecting fails right away. No discovery. Selecting UDP without the feature fails with an explicit
  error.
- In-process transport (`in_process` feature): a device running in the same process (simulators, tests) registers
  a path with `in_process::device(path, max_message_len)` and serves `ww_device::Server` with the returned
  `DeviceTx` / `DeviceRx`, the host connects with `ClientConfig::in_process_path(..)` through the regular
  `PreparedConnection` flow (link setup, version check, introspection, timeouts, streams). `in_process::TokioClock`
  is a `ww_device::Clock` for devices on the host. Integration tests under `tests/` now run on it, against the real
  event loop.

- `DynResource`: use any device API known only at runtime (from introspection data or a saved bundle), without
  generated code. Walk it by names and indices (`root.child("periph")?.index(0)?.child("gain")?`), call methods, read
  and write properties with `ww_self::ValueOwned` values, open streams (`DynStream`) and sinks (`DynSink`), read valid
  indices of arrays; async and blocking variants. Bytes on the wire are the same as with a generated client.
  `DynResourceKind` tells what a resource is, with its argument, return and property types. `ww_numeric` is
  re-exported.
- RTT transport (`rtt` feature): `ClientConfig::rtt(target, speed_hz)` connects through a debug probe with probe-rs,
  to a device serving over RTT (`ww_device::rtt`). The probe is selected with VID:PID and serial filters placed
  after `rtt(..)`, filters before it describe the device (e.g., a driver crate's `default_config()`) and are not
  used for the probe; WireWeaver USB is not tried with RTT selected. Probe IO runs on a dedicated thread polling the
  `ww_up` / `ww_down` channels, the framing is the stream mode shared with the device (`RttHead` / `RttChecksum` /
  `RttTail` from `ww_link`). Selecting RTT without the feature fails with an explicit error instead of
  "no devices found".
  `ClientConfig::rtt_elf(path)` / `rtt_control_block_at(address)` skip scanning RAM for the RTT control block
  (~1.5 s for 144 KiB through an ST-LINK, tens of milliseconds with the address known); RAM is scanned anyway if the
  running firmware doesn't match.
- Per-resource API compatibility checks. If the device reports the same API hash as the client was generated with,
  nothing is checked. Otherwise, client and device introspection data are compared for every method, property,
  stream and trait (argument, return, property and stream types, property access, trait origin), following the
  evolution rules: e.g., an `Unsized` struct may gain trailing fields, but the reading side's extra fields need
  `#[default]`. Using a missing or incompatible resource fails locally with `Error::NotImplementedByDevice` or
  `Error::IncompatibleResource`, instead of sending a request the device would misread; all such resources are
  logged once on connect. If the device API is unknown (introspection disabled and not cached), `#[since]` of the
  resource is checked against the device's API version and fails with `Error::OlderProtocol` (was not checked before).
  Only absolute paths are checked, trait-client paths without an attachment base path are not.
  A trait or type whose definition is skipped on one side is checked by origin and crate version, and by signature
  when the versions are the same, which catches a definition changed without bumping its crate version.

- `evolution` module, the evolution checker: `evolution::compare(old, new)` compares two crate snapshots
  (`ww api save` bundles) and returns a `Report` with the kind of change (`Change::None`, `DocsOnly`, `Compatible` or
  `Breaking`), the reasons, and warnings (additions without `#[since]`). `Report::check_version()` fails if the new
  crate version doesn't bump the required position: breaking changes need the breaking position, any other change,
  doc comments included, the compatible one. Resources are compared both ways with the same rules as the
  per-resource compatibility check; renames and removals are breaking too, as they break Rust code.
- `evolution::diff(old, new)` lists every difference between two crate snapshots as `evolution::Difference`s (added,
  removed, changed, or doc comments changed), doc comments included, without classifying them.
  `Report::minimal_version()` gives the smallest version the new one has to be.
- Per-resource compatibility check: types may gain new fields in between the old ones, in their unused padding bits,
  if no old field moves and the new ones read all zero bits as a valid value. `Unsized` types always start at a byte
  boundary, `final_structure`, `self_describing` and `sized` ones are checked for every bit offset they can start at.
  Before, such fields were only compatible at the end of an `Unsized` type (with `#[default]`), and other types
  were incompatible whenever the number of fields differed.

- `snapshots` (re-export of `wire_weaver_snapshots`): API snapshots of `ww_global` and `ww_stdlib` crates, looked up
  by crate name and version with `snapshots::get()` or `snapshots::all()`. The per-resource compatibility check uses
  them to calculate the signature of an in-line trait or type that refers to skipped ones, which was not checked
  before.
- Introspection data downloaded from a device or loaded from `~/.wire_weaver/` has the traits and types the device
  left out (because they are known from snapshots) put back from snapshots, if their signatures match, so
  `Introspect::get()` and friends return the full API. Ones that are not known are logged and left skipped.
  The same is done for the client's own API embedded by codegen.

- `DeviceInfo` is filled from the USB API id interface string (falling back to the product string): API name,
  version, truncated hash and user label are known without opening the device, so `.user_label_eq()` and
  `.implements_api()` filters now work for USB. `DeviceInfo` gains `location` and implements `Display`.
- `list_usb_devices()` lists devices reporting an API id, `list_all_usb_devices()` lists all USB devices, neither
  opens a device.
- `ClientConfig::client_version()` sets the API crate name and version sent to the device during link setup.
- `ClientConfig::serial_contains()` selects a device by a part of its serial number.
- `ClientConfig::matches(&DeviceInfo)` checks a device against the config filters, e.g. to list only the devices a
  connection would consider.
- `DeviceInfo` gains `usb: Option<UsbLocation>` (bus id, port chain, VID and PID).
- `Introspect::download()`/`download_blocking()` (and `get*()` on a cache miss) save the downloaded API bundle to
  `~/.wire_weaver/`, so a device whose API was seen once is not downloaded again on the next connect. The bundle is
  only cached if its hash matches the one the device reported.
- `Introspect::with_timeout()` sets the introspection download timeout, restarted after each received chunk
  (defaults to the Commander's default timeout).
- `Stream::recv_all_bytes_timeout()`/`recv_all_bytes_timeout_blocking()` fail if no event arrives within the timeout.

### Fixes

- A downloaded API bundle is cached in `~/.wire_weaver/` only when the device's API crate name is a plain crate name
  (letters, digits, `_`, `-`): the name made the file name as it was, so a device could name a path outside the cache
  (`../x`), and with the rewrite of cache files that don't read back, write there. Other names are logged and not
  cached.

### Breaking

- `DynResourceKind::Method` has an `errors` field (API-32), matches need `..`.
- One `?` per call (CLT-24, `docs/api/methods.md`): a method returning `Result<T, E>` gives `Result<T, CallError<E>>`
  from `call()`, `blocking_call()` and `call_promise()` instead of `Result<Result<T, E>, Error>`. `CallError` is
  `Device(E)` (the method's `Err(e)`), `Unimplemented { resource }` (the handler returned `Unimplemented`, or the
  device's API doesn't have the method: `NotImplementedByDevice`) or `Client(Error)`; `Display` and `source()` are the
  inner error's, `std::error::Error` when `E` is. Replace `??` with `?` and `Ok(Err(e))` with
  `Err(CallError::Device(e))`; a `thiserror` enum takes `#[from] CallError<E>`. Methods without `Result` keep
  `Result<T, Error>`.
- A property with a user error type (`property!(rw mode: u8, ModeError)`) gives `Result<(), CallError<ModeError>>` from
  `write()` / `blocking_write()` and `Promise<(), CallError<ModeError>>` from `write_promise()`, the user error as
  `CallError::Device` instead of `Error::RemoteError` with `ErrorKind::UserBytes`. `Error::RemoteErrorDes` (the user
  error formatted into a string by `write_promise()`) is removed.
- `PreparedCall<T, E = Error>`, `PreparedWrite<E = Error>`, `Promise<T, E = Error>` and `PromiseState<'_, T, E = Error>`
  take the error type (`PreparedWrite`'s parameter was the user error type, `()` without one; now it is `Error` or
  `CallError<UserError>`). `Promise::take()` needs `E: Display`. `Commander::prepare_call()` and `prepare_write()` take
  a `resource: &'static str`, the item's name for `CallError::Unimplemented` (generated code passes `Trait::item`).
- `Sink::open()`, `close()` (and `_blocking`) take `&mut self`, same for `DynSink`: on a credit sink they reset or
  flush its state.
- `DynResourceKind::Stream` has a `flow: Option<FlowControl>` field.
- `ClientConfig::websocket_addr(addr, port, path)` is replaced by `ClientConfig::websocket_url(url)`, which also
  takes host names. The unused `net` feature is removed, use `ws`.
- `ClientConfig::udp_addr(addr, port)` takes a single `"host:port"` string now (host names are resolved when
  connecting), e.g., `udp_addr(format!("{ip}:{port}"))`.

- `PreparedWrite::write_promise` returns `Promise<()>` instead of `Promise<E>`. `PreparedWrite<E>`'s `E` is now the
  property's user error type (`()` if it has none) instead of `Result<(), E>`, generated `write_*` functions changed
  accordingly. Code naming these types has to be updated, e.g., `Promise<Result<(), MyError>>` → `Promise<()>`.

- `SeqTy` is `u32` (was `u16`). Request seq numbers cycle through 1..=127, so they are serialized into 1 byte, bigger
  ones (up to `ClientConfig::max_seq()`, `DEFAULT_MAX_SEQ` = 2 097 151 by default, 3 bytes) are only used while
  all of these are in flight. `Command::Connect` gains `max_seq`. `Command::SendMessage` bytes must start with the
  5-byte seq placeholder of a serialized `ww_client_server::Request` (the unused part of it is dropped before
  sending), also for requests without an answer, which are now sent with seq 0 trimmed to 1 byte. Wire-incompatible
  with devices built against the previous `ww_client_server`.
- `Error` gains `NotImplementedByDevice` and `IncompatibleResource` variants, exhaustive matches need new arms.
- `IntrospectBundle` gains `sent_size`, the size of the introspection data as sent by the device, and
  `sent_api_bundle`, the introspection data as sent, before traits and types known from snapshots were put back into
  `api_bundle`; code constructing it must set both.

- `connect()`/`connect_blocking()` report why they failed instead of a generic "No devices found to connect to":
  - `Error::DeviceNotFound` is now a struct variant with the config's `filters` and the connected WireWeaver
    devices that did not match them (`unmatched`), both printed in the message. Match it with
    `Error::DeviceNotFound { .. }`.
  - New `Error::ConnectFailed { device, reason }` when the selected device fails to open or complete link setup;
    busy and (on Linux) permission denied errors include a hint on the likely cause.
  - New `Error::NoTransportSelected` when the config selects no transport (e.g., `.usb()` is missing).
  - Failing to list USB devices is returned as an error instead of being ignored.
- Device filters of different kinds are now all required instead of any one being enough, e.g.
  `.usb_vid_pid(..).serial_eq(..)` selects only the device with that serial, not every device with that VID:PID.
  Filters of the same kind are still alternatives. Configs relying on the old "any filter" behavior must drop the
  filters that shouldn't restrict the selection.
- `.usb()` without any filters now selects the only connected USB device reporting a WireWeaver API id, instead of
  selecting nothing. Without `.usb_vid_pid()` or `.usb_port_chain()`, devices not reporting an API id are not
  considered.
- `DeviceInfo` has a new public field `usb`, code constructing it must set it.
- `Introspect::download_promise()` is renamed to `Introspect::get_promise()`, since it checks the cache first like
  `get()`. It now resolves to an error if the device has introspection disabled, instead of a deserialization error.

### Fixes

- The padding-bit layout check expands nested arrays of a device's types only up to 65 536 leaves, instead of
  without limit.
- The padding-bit layout check (compatibility of a device's types that gained fields) is bounded in its work too, not
  only in array leaves: in-line structs with many fields of other such structs made exponentially many leaves (or
  visits, for empty ones) from a few hundred bytes of introspection data and hung the host; now "types are too large
  to compare their bit layouts". Old fields are looked up by path and overlaps found by binary search, instead of
  quadratic scans over up to 65 536 leaves.

- Dropping a `Commander` clone no longer disconnects the device for every other clone: only the last one to drop does. `ww info` and `ww report` ended with "Called a method that required event loop to be running" because the trait clients of `ww_report::Contract` disconnected on drop and `ww` then disconnected again.

- A device whose skipped trait or type has another signature than the host's snapshot (built from another revision
  of an unpublished crate, e.g. `ww_si::Volt` on the Donguru M0+ firmware) is no longer refused as "has a
  different definition on each side" (EVO-9): its definition is looked up by signature in the definition cache
  `~/.wire_weaver/definitions/`, put back with a warning and compared by the evolution rules. Only when it is not found
  does a resource using it fail, with both signatures, the likely cause and how to fix it.
- `multi_read()` returns an error instead of panicking when the device's answer doesn't deserialize, or for
  resources below the root level (not supported yet), and no longer prints the answer to stdout (CLT-15).
- A request sent while every seq number is in flight waits for one instead of failing with "No more request IDs
  available" (CLT-18), and goes out in order once a reply frees one. A fire-and-forget stream sideband sent right
  after a call returned could get lost this way with a small `ClientConfig::max_seq`.
- USB: endpoint addresses and the interface number are no longer hardcoded (`0x01` / `0x81` on interface 0). They are
  read from the active configuration descriptor. The client picks the interface with WireWeaver class/protocol
  (`0xFF` / `0x37`), or for devices not reporting it, the first interface with a bulk or interrupt IN/OUT pair.
  Composite devices where the WireWeaver interface isn't first, or gets other endpoint numbers, now connect.
- Stream and sink constructors (generated `<stream>()` / `<stream>_blocking()`, `observe_<property>()`,
  `Commander::prepare_stream` / `prepare_sink`, `DynStream`, `DynSink`) returned before the event loop started routing
  events to them, so events the device sent right after were sometimes dropped and a following `recv()` waited
  forever. They now return once the stream is registered.
- A stream sideband request (`open()`, `close()`, `sideband()` on `Stream` and `Sink`) kept its seq until the default
  timeout, even when the device replied with a sideband event: the reply was only routed to the stream. Its seq is
  now released when the reply arrives, so a burst of sideband requests no longer runs out of request IDs.
- `write_promise` never succeeded: the empty reply was deserialized as `Result<(), E>` and failed with
  `OutOfBoundsReadBool`. A user error (`property!(rw name: T, UserError)`) was deserialized as `Result<(), E>` as
  well and failed, it is now formatted with the user error type into `Error::RemoteErrorDes`. `read_promise` no longer
  deserializes a user error as the property type, it returns `Error::RemoteError` with the raw bytes, same as `read()`.

- A late reply to a timed out request is no longer taken for the answer to a new request that got the same seq: the
  seq of a timed out request stays in use until the late reply arrives (which is then dropped) or until 10 s after the
  request was sent (`LATE_REPLY_WINDOW`), its own timeout still fails the call on time.
- Evolution diff and padding reuse checks tell a relocated `#[flag]` (`TypeOwned::Flag`) from the `Option` or
  `Result` field with the same name, a flag is a 1-bit field in the layout.
- Connect failing because the transport itself could not be opened (e.g., USB interface busy) could report a dropped
  channel instead of the actual reason.
- `connect()` returns `Error::AmbiguousDeviceChoice` listing the matched devices one per line, instead of printing
  them to stdout in Debug format and returning a generic "Ambiguous device choice" error.
- Introspection cache lookup falls back to the bundle without doc strings when the one with doc strings is not
  cached, and matches exact file names instead of any name containing the hash.
- A missing `~/.wire_weaver/` directory or an empty device API hash is a silent cache miss instead of a warning on
  every connect.
- Introspection download no longer hangs `connect()` forever if the device never answers, it times out instead.
- Failing to download introspection data during `connect()` is logged instead of silently ignored.
- `PreparedDisconnect::asynch()`/`blocking()`/`keep_streams()`/`keep_streams_blocking()` return only after the
  transport is closed and the USB interface is released. Connecting to the same device right after a disconnect
  used to fail with "interface is busy (errno 16)". Queued outgoing USB packets (including the final Disconnect) get
  up to 100 ms to go out before they are cancelled.

- Connect intermittently failed (about half of the attempts on real hardware): when the transport's rx half and
  `TransportUp` arrived at the same time, the rx task could drop the rx half, closing the USB IN endpoint. The device
  reply was then never read, and a stale `DeviceInfo` was left for the next session.
- First request sent right after `connect()` returned could be rejected with "ignoring SendMessage while
  disconnected", because rx unblocks the caller before tx sees `LinkReady`. Requests arriving during link setup are
  now held and sent once the link is up, or failed with `Disconnected` if setup fails.
- Generated clients never sent their API version (empty `crate_id` in `LinkSetup`), so they were treated as dynamic
  clients and version compatibility was not checked on either side. It is now set automatically.
