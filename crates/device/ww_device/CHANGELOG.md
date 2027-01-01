# ww_device changelog

## Unreleased

### Breaking

- The module `lifecycle` and `with_lifecycle` are gone: use `arming::Arms` with `with_arming`, feature `arming` instead of `lifecycle` (SRV-118).
- `SendError::NoTime` is gone: `with_send_limit`, feature `send-limit`, ends a write to a host that no longer reads (SRV-118).
- `client::hold` with `take_hold`, `feed_hold` and `end_hold` is gone: use `client::arming` with `arm`, `ping` and `disarm` (SRV-118).
- `ModuleTraits::request_into_mount` returns a `Result`: hand it on as `global_into_mount`'s answer (SRV-129).

### Fixes

- After a hold, the frame in the place of the next slot comes back first on each bus: `CanHold::clear_way` (TR-51).
- The hardware of each bus gets its slot before the next bus is prepared: `CanHold::go_on_and_arm` (TR-55).
- A slot is prepared in the same time however many frames the hold took back (TR-51).
- Receiving a frame on two redundant CAN buses takes 26 % fewer instructions on a Cortex-M0+ (TR-49).
- A task that waits for a call or a bus takes one place, also where an optimized build has two vtables for its waker (CLT-130).
- A board keeps its node id after one false heartbeat, and reports `Event::OwnIdHeard` (CBUS-27).
- `RedundantCan` without the schedule takes no copy that a long block held back for a new frame (CBUS-23).
- A task waiting on `RedundantCan` no longer wakes itself without end in some optimized builds (TR-49).
- The firmware client connects when a late hello restarts the device's session: it greets again, five times at most (CLT-124).
- A slot forgot a stream that a second client still had open when the first one closed it (SRV-81).
- One client's `Close` ended a mounted module's stream for every client; the module now hears only the last one (SRV-81).
- A slot closes what a crashed client had open; own `EventOut`s pass `is_gone` on or call `ModuleSlot::connection_lost` (SRV-81).
- `Observed` ends with `Refused(NotObservable)` on a board without any observable property, not with a bad path (EVO-118).
- A global path too long for the scratch buffer with its path into a slot is answered so, not `TraitNotFound` (SRV-129).
- Armed and held levels keep a waiting read that names a mounted API; an arming call that names one is refused (SRV-129).
- The blocking server answers a ping of an armed level without its dispatcher's stack frame, 616 B less on Cortex-M0+ (SRV-122).
- `Hold::limit_stops` gives each stop a window of its own: the second of two went out again after a bus-off (TR-49).
- A module's `Outbox` takes only events the slot can pass on, `ModuleSlot::event_len_max` long (SRV-124).
- A slot refuses more than `CLOSABLE_MAX` (8) open streams and observed levels with `Overloaded`, and closes every one (SRV-124).
- An RTT write that a full channel skipped counts as nothing written, so no bytes are lost (SRV-125).
- `Schedule::is_joining` also holds when the clock takes a node out of its slots, 5 s at most (TR-51).
- A node with a better time of its own keeps its slots until it becomes the time leader (TR-51).
- A node that starts keeps its scheduled values back until it has the bus's time, 2 s at most: `Schedule::is_joining` (TR-51).
- A hub's `disarm` of a lost program leaves the outputs on where a person chose `KeepGoing`, as a missed ping does (SRV-122).
- The interrupt of a `Schedule` reads every waiting received frame, also after its counts: controllers with room for 3 lose fewer (TR-51).
- `RedundantCan` keeps the order when frames reach two buses' queues while it looks at them; it dropped one as late (TR-49).
- `RedundantCan` passes the older frame first when two buses bring different ones: a split message stays in one piece (TR-49).
- `RedundantCan` also passes an older frame of another priority first when that one's predecessor is missing (TR-49).
- `RedundantCan` keeps the frames that no bus sent when a bus leaves while the other one lags (TR-49).
- `RedundantCan` delivers no frame twice that one bus sent right before its bus-off (TR-49).
- A node on CAN loses no new frame whose count came round behind its filters (TR-57).
- The interrupt of a `Schedule` gives way between the frames it takes back: a slot's value is set in time (TR-51).
- `Hold` asks for no outcomes when none can be new; drivers can implement `TakeBack::has_outcomes` for it (TR-51).

### Features

- `TakeBack::read_first`, `CanHold::slot_waits` and `go_on_to_slot`: a driver names the frame in the way of a slot (TR-51).
- `with_discovery_only` on the blocking server: discovery without a Chorus node, for a bootloader (CBUS-2).
- Feature `brief-link`: a small firmware leaves out who the host is and the loopback test (TR-28).
- Feature `lock`: a server generated with `lock = true` can refuse lasting changes (CBUS-26).
- Feature `time-limits`: a node takes the time of listed leaders only, and no step over a limit (CBUS-25).
- `with_arming` serves an API without `ww_arming::Arming` too: its safe values are written at the start and before a restart (SRV-122).
- `LinkTable::is_gone` and `ModuleSlot::connection_lost`: tell and end what a gone client left open (SRV-81).
- `ModuleSlot` counts its loads in its presence, and refused requests in `ModuleCounters::stale` (SRV-129).
- `ModuleSlot` runs a commit that names its load only in that load, else it answers `MountChanged` (SRV-129).
- `ModuleSlot` refuses a commit from before a restart that names the load of now: nothing is staged (SRV-129).
- A commit after a write the module refused, with no other since its load, is answered `MountChanged` (SRV-129).
- `ModuleTraits::request_into_mount` names the loaded module's API in the request (SRV-129).
- `mount::flat::answer_request` answers a request that is already decoded (SRV-124).
- `ModuleSlot::link_lost` closes a module's streams and observed levels once no client is left (SRV-124).
- `Module::unsent` tells a module that the parent refused events it had counted as sent (SRV-124).
- `rtt::BlockingRttSink` and `BlockingRttSource`: the blocking server on RTT channels (SRV-125).
- `blocking::PacketSink` has `WHOLE_MESSAGES` and `write_message`, for a medium that is a byte stream (SRV-125).
- `rtt::init_channels`, with the feature `rtt-init`, makes WireWeaver's two RTT channels (SRV-125).
- `mount::flat`: the answers of an API without a generated server, for a `Module` of one's own; `Outbox::room` is public (SRV-123).
- `mount::flat::late_reply`: a `FlatApi` answers a call later (SRV-123).

### Breaking

- `ModuleSlot` and `ModuleTraits` need the feature `mounts`: turn it on in firmware with a slot (SRV-129).
- A `ModuleSlot` answers `MountChanged` to requests built for another API or without a tag: update clients first (SRV-129).
- `CanHold::read_received` tells whether there was a frame: a CAN driver returns it, a wrapper passes it on (TR-51).
- `CanQueueState` has the field `is_error_passive`: a CAN driver fills it, or sets it to `None` (TR-49).
- `CanQueueState` has the field `unsent_at_off`: a CAN driver fills it, or sets it to `None` (TR-49).
- `can::hold::Hold` moves one frame for each call of `go_on`: call it until it says false (TR-51).
- `TakeBack::take_back` hands out no data: drivers implement `read`, `forget` and the `Taken` argument (TR-51).
- `CanHold::drop_held` asks about one frame for each call: repeat it until it says false (TR-51).
- `Hold::next_old` replaces `Hold::drop_old`: it only tells the time, and `go_on` drops the values (TR-54).

### Changed

- `CanRx::has_frame`: a CAN driver with it makes empty redundant buses cheap; a wrapper passes it on (TR-49).
- `CanQueue::cancel_all_but`: a CAN driver without it cancels all frames as before; a wrapper has to pass it on (TR-49).
- `Hold::drop_all_but` drops the oldest frames that wait, and `TxWaits::cancelled_all_but` counts them as never sent (TR-49, TR-50).
- `can::hold::Hold` reads outcomes, takes frames back and drops an old value in separate steps: shorter critical sections (TR-51).
- `CanQueue::tries_again`: a wrapper of a CAN driver has to pass it on, or old values delay a frame (TR-54).
- The interrupt of a `Schedule` also reads received frames, so few are lost where a controller has room for 3 (TR-51).
- `RedundantCan` calls `OwnBytes::fill` before it locks the buses (TR-49).
- Shorter critical sections change no message: old and new nodes still share a bus (TR-51).
- Starting slots by hardware changes no message: old and new nodes still share a bus (TR-55).
- Old and new nodes share a bus: no message changed. A node without the schedule may send during the slots (CBUS-23).
- `RedundantCan` looks at its queues one bus at a time, also for `run`: shorter critical sections (TR-49).
- `RedundantCan` locks its drivers for one bus at a time when it sends a stop: shorter critical sections (TR-53).
- `CanHold::go_on_all`: a slot on several buses is prepared sooner, as no bus that is done is asked again (CBUS-23).
- A slot is requested on every bus before the bookkeeping of any: the second bus starts sooner after the first (CBUS-23).
- `SlotStats::late` goes by the start on each bus; `Schedule::late_on` counts the late frames of each (CBUS-23).
- `can::schedule` no longer divides in the slot interrupt, nor `can::age` for each value: slow on a Cortex-M0+ (CBUS-23).
- The interrupt of a schedule prepares each frame 300 µs ahead and starts it at the slot: `SlotInterrupt::with_lead` (CBUS-23).
- `Slot::before` counts from that preparation: a value set after it goes out in the next cycle (CBUS-23).
- `RedundantCan` locks its drivers for one bus at a time when it sends: shorter critical sections (TR-49, TR-51).
- `can::age::MaxAge` counts in microseconds, without a 64-bit division in a critical section (TR-54).
- The bus's time sync goes out at priority 6, was 7; old and new nodes follow each other on one bus (CBUS-5).
- `can::redundant`: a frame costs a third to a half of the instructions, and 1.7 KB less flash at `opt-level = "z"` (TR-49).
- The table of holds keeps sets of places and counts in microseconds: 1.4 KB less flash in Portwright (SRV-118).
- Holds: what limits a write is one function for all writes and servers, 1.7 KB less flash in Portwright (SRV-118).
- `client`: 1 to 5 KB less flash; an async method costs 0.4 KB, was 0.7 KB at `opt-level = "z"` (CLT-14).
- The arguments of an async `client::Call` are `Sync`: its future keeps a reference to them (CLT-14).
- A static `client::Peer` is in `.bss`: its bytes are no longer in flash (CLT-14).
- A server no longer links the decoder of a device's messages: 0.7 KB less flash at `opt-level = "z"` (CLT-14).
- Async `Server` answers a long loopback batch over several `handle` calls, so servers beside it get turns (SRV-110).
- Mount event closures are `FnMut`, as `EventOut::send_with` takes them (SRV-107).

### Fixed

- A stop or slot that only one of several buses brought passes the ordinary frames of the others at once (TR-49).
- A node on several buses loses no frame that only the bus behind has, also of another priority (TR-49).
- A node on several buses loses and repeats no message when one receive queue is far behind another (TR-49).
- A prepared slot no longer passes a second stop or an earlier slot while a stop is on the wire (TR-51).
- A node on several buses asks its drivers about a stop only while one may wait: shorter critical sections (TR-53).
- A time sync that a slot passed on one of several buses counts as skipped there, not as sent (CBUS-23).
- A dead bus of several no longer counts as working when its node changes to slots (CBUS-23).
- A server on several buses that was busy for five cycles or more loses no received frames (CBUS-23).
- A slot timer that stops in a block no longer makes a send on several buses wait for ever (CBUS-23).
- A node on several buses outside its slots no longer takes a copy a block held for a new frame (CBUS-23).
- `SlotStats::late` includes the time to give the frame to every bus (CBUS-23).
- `SlotStats::skipped` counts each slot once when the timer interrupt misses whole cycles (CBUS-23).
- CAN: the first request of a new session was dropped in about 1 of 64 connections (TR-6).
- Async `Server` sends a waiting reply on time beside a busy server of the same task (SRV-111).

### Features

- Firmware arms a level of another board: `arm`, `ping` and `disarm` of the async and blocking client, `client::arming` (SRV-122).
- `Arms::armed_changes` and `end_changes`: a property of the last end is not sent again when a level is armed (SRV-122).
- `Arms::armed`, `last_end` and `changes`: a firmware shows all armed levels in one property (SRV-122).
- The link session of an armed program is never given to a new host (SRV-122).
- `Arming` tells a missed ping, a lost program and a person's stop apart, and reports steps, ages and kept outputs (SRV-122).
- `can::CanFilters`, from `ww_link`: the filters of a node and its groups (CBUS-24).
- `CanHold::arm_slot` and `is_slot_started`: hardware starts the frame of a slot on time. By default nothing changes (TR-55).
- `Arming` is the answer of `arm_slot`: a frame behind another one is armed when that one has ended (TR-55).
- `CanHold::ARMED_AHEAD`: `slot-servo` keeps one start offset for the hardware and one for the CPU, per bus (TR-55).
- `TakeBack::arm`, `armed_started` and `call_off`: `Hold` stops the hardware before anything else needs the queue (TR-55).
- Feature `slot-servo`: the start offset of a schedule's slots sets itself on each bus by the controller's timestamps (CBUS-23).
- `CanHold::request_slot` and `start_slot_on_each`, both with defaults: a driver starts a slot apart from its bookkeeping (CBUS-23).
- `CanRx::next_priority` and `CanRxFrame::priority`: redundant buses lose no frame behind one of another priority (TR-49).
- `SlotInterrupt::with_start`: the interrupt comes ahead of a slot and waits, so the frame starts on time (CBUS-23).
- `can::waits::TxWaits::taken_back`: a frame that goes back to the controller later isn't counted as never sent (TR-50).
- `CanHold::prepare_slot` and `start_slot`: a driver has the frame before its slot; the default sends as before (TR-51).
- `Schedule<4, EachSlot>` counts sent, late, empty, skipped, not sent and delayed frames of each slot: `Schedule::slot_stats` (CBUS-23).
- `RedundantCan::with_slots`: slots go out on every bus with one identifier; a block marks no bus as stuck (CBUS-23).
- `From` of `Sending` and `OwnSlotStats` for the types of `ww_chorus_api::SlotSchedule`, which a node's API shows (CBUS-23).
- `CanHold` has `slots` and `BUSES`: a driver tells what became of the slots' frames on each bus (CBUS-23).
- `can::hold::CanStop`: one frame of level 7 passes the waiting frames of its node, and is kept until acknowledged (TR-53).
- `&RedundantCan` is a `CanStop`: after one bus delivered a stop, the others give it up a copy window later (TR-53).
- `can::redundant::InterruptMutex`: a `RedundantCan` sends stops only with a mutex that an interrupt may lock (TR-53).
- A stop sent again after one bus delivered it is a new one, and no other bus gives it up (TR-53).
- `can::age::MaxAge`: a `Hold` drops published values older than a limit; `CanTx::send_frame` tells them apart (TR-54).
- Feature `schedule`: `can::schedule` sends a node's values in the slots of its bus's schedule, from a timer interrupt (CBUS-23).
- `can::schedule::Slot::set` takes the time of the measurement; a value older than a period is not sent (CBUS-23).
- A node that changes to its slots drops waiting ordinary messages of scheduled properties: no older value follows (CBUS-23).
- A change of a node's ranks sends no value again, and a lost node id stops its slots at once (CBUS-23).
- `with_schedule` on both servers: without a good clock a node publishes the same values as ordinary messages (CBUS-23).
- `CanQueue::has_only_dropped`: values dropped on all buses of a `RedundantCan` no longer hold up the next frame (TR-54).
- `CanTx::set_age`: how old the next published value is already, for `can::age::MaxAge` (TR-54).
- `CanHold::drop_held`: drops kept ordinary frames that the caller picks, for a node that changes to slots (TR-51).
- `can::hold`: a CAN node takes its waiting frames back for the slots of a schedule, and returns them (TR-51).
- `can::hold`: `Hold::reset` is for a controller that forgot its frames, after a new node id or bit rate (TR-51).
- `CanTx::IS_SCHEDULED`: urgent events go out at level 5 at most, so none enters a block (TR-51).
- Feature `tx-waits`: `can::waits::TxWaits` tells how long each frame of a CAN node waited, by priority (TR-50).
- `RedundantCan::split_voting`: with three buses a frame is passed on once two copies agree (TR-49).
- `Server::with_time_on` and `chorus::BusSyncs`: a node on several CAN buses follows and gives the time (TR-49).
- `RedundantCan::set_window`: another window for both halves after a change of the bit rate (TR-49).
- `can::redundant::OwnBytes`: bytes of a marked frame that differ from bus to bus, and its stamp on each (TR-49).
- `can::redundant::RedundantCan` (feature `redundant`): the drivers of several CAN buses as one; `can::CanQueue` is what each needs (TR-49).
- Feature `arming`: `Server::with_arming` writes a level's safe values when its program's pings stop (SRV-122).
- Feature `send-limit`: `Server::with_send_limit` gives up a write to a host that no longer reads (SRV-122).
- `lifecycle::SmallHolds`, and `BYTES` or `REPORT` 0 of `Holds`: no holder's own values, no detailed report, 5.8 KB less flash (SRV-118).
- `Holds::last_action`: the last action of the whole device, with level, holder and result (SRV-118).
- `Holds::open_holds` lists the levels that are held; `open_changes` counts what changes the list (SRV-118).
- `Holds::set_time`: the hold time of a program that asks for none, as a person chose it (SRV-118).
- `DeviceLink::on_bytes`, `MessageRx::received`: bytes of a message still coming in put the peer timeout off (SRV-120).
- An observed value longer than the link takes is dropped with a warning; one a busy link refuses is sent later (SRV-118).
- `client`: `take_hold`, `feed_hold` and `end_hold` on both firmware clients, with feature `lifecycle` (SRV-118).
- Feature `lifecycle`: `Holds` and `Server::with_lifecycle` answer and end holds, and bring a level to its safe state (SRV-118).
- `on_device_start` and `on_going_down` write the declared values at a start and before a reset (SRV-118).
- A holder's own value with the effect `reset`, `unprotect` or `permanent` is refused with that reason (SRV-118).
- `blocking::Server::with_lifecycle`: holds on a blocking server; `poll_timed` ends them (SRV-118).
- A session that has a hold is never evicted for a new host (SRV-118).
- A write that the host doesn't take is given up when a hold ends: the safe state no longer waits for it (SRV-118).
- Another server of the device ends a hold 100 ms after its time, when the holder's server is busy (SRV-118).
- `blocking::LimitWait`: a sink says how it ends a write in time; `with_lifecycle` of the blocking server needs it (SRV-118).
- The end of a hold also drops what waits in a Chorus node, and what arrives during the steps (SRV-118).
- What a server sends delays a safe state by 100 ms at most; later messages are dropped with `SendError::NoTime` (SRV-118).
- A server that sleeps is woken when another one takes or ends a hold (SRV-118).
- A sign of life that arrived while a write went over the end of the hold still counts (SRV-118).
- Only time inside writes counts against these 100 ms; `blocking::LimitWait::now` tells it on a blocking server (SRV-118).
- `End` behind a request that was dropped with its link counts as a loss, also `Leave` (SRV-118).
- `Holds` takes `SERVERS`, 4 async servers by default; `with_lifecycle` panics for one too many (SRV-118).
- A hold asked for during a safe state is refused with "the way to its safe state", not the last holder's name (SRV-118).
- `client::hold::Held`: when firmware feeds a hold it has on another board (SRV-118).
- `client::Stream`: plain, counted and reliable streams in a static ring; a full ring counts what it drops (CLT-127).
- `client::Observed` keeps a property's newest value, `client::Samples` every sample; both open again after a reconnect (CLT-128).
- `client::Sink` keeps unacknowledged items in a static ring, `client::SinkFrom` reads them again from flash (CLT-129).
- `PeerLink::with_routes`: the loop's list of streams, properties and sinks; without it none of their code is linked (CLT-127).
- `chorus::caller::BusCaller` with `Server::with_caller`: a node calls, reads, writes and hears other nodes (CLT-130).
- `client::Peer` and `client::Client`: the async client of firmware, its calls in a static pool, freed when dropped (CLT-14).
- `Server::with_peers`: a board that serves calls other boards over the same medium (CLT-14).
- `client::blocking` (feature `client`): the blocking client of firmware, over any packet line (CLT-14).
- `uart::blocking_line`, `BlockingUartSource` and `BlockingRead` (feature `client`): that client over a UART driver (CLT-14).
- `uart`: `uart_server`, `UartSink`, `UartSource` and `BlockingUartSink` serve a host over a UART driver (TR-7).
- `can::UrgentQueue` with `CanSink::with_urgent` (feature `urgent`): one-frame events pass a long reply (TR-35).
- `waiting::RequestQueue` with `with_waiting` (feature `waiting`): both servers serve waiting requests by priority (SRV-44).
- `LinkConfig::rx_frames`: a CAN node names the request frames its receive FIFO has room for (TR-37).
- `with_bulk` on both servers: a node takes bulk transfers, `chorus::Bulking` wraps its `Chorus` (CBUS-7).
- `CanSink::anonymous`/`set_source` and `CanSource::unaddressed`/`set_own`: CAN nodes without a node id (CBUS-2).

### Documentation

- A README, a comment on the `defmt` feature, and a fixed broken doc link in the `udp` module docs.

### Breaking

- Servers send data on Data2, `DevicePing` and `DeviceLoopback`, and ignore what other devices send (EVO-113).
- `LinkConfig` gains `rx_frames`: struct literals that name every field add it (TR-37).
- `DiscoveryTx`, `TimeTx` and `BusMedium` take the sender key as a type parameter: implementations name it (CBUS-13).
- `CanTx::send` takes a `mark`, `CanRxFrame` and `Addressed` gain `stamp`: pass `None` without hardware timestamps (CBUS-5).
- `take_event` gives a node id as a `KeptId`, and `IdConflict` when another board uses the fixed id (CBUS-17).
- `take_event` gives `TryBitRate` and `ReturnBitRate` for a switch of the whole bus, was `SwitchBitRate` (CBUS-16).
- The session of a CAN sender, and `CanSink`'s key, is a `ww_link::can::SourceId` (CBUS-2).
- `PacketSource::Key` is a `FrameKey`, `ReceivedFrame` gains `gap`, `DatagramSocket::Addr` is a `SessionKey` (TR-6).
- `MessageTx::write_message(kind, priority, message)`: implementations add the `Priority` parameter; control messages use `CONTROL_PRIORITY` (TR-27).
- `MessageTx`, `MessageRx` and `PacketSink` gain a sender `Key`; `Server::handle` returns a `SessionEvent`, `link()` a `LinkTable` (TR-28).
- `PacketSource::Key` no longer needs `Default`, so a socket address can be the key (TR-28).
- `udp_server(config, &socket, clock, buffers)` serves `N` hosts; `UdpConnection`, `Shared`, `Direct` are gone, `UdpPeers` is std-only (TR-28).
- `mount::Outbox` replies take a `Route`; a mount slot answers each request on its caller's connection (TR-28).
- `PacketSource` has a `Key` type, and `read_packet` returns `(len, key)`: single-sender media use `()` (TR-26).

### Features

- `Server::with_time` takes part in the choice of the time leader with the unique id of its heartbeats (STD-51).
- `blocking::Server` serves Chorus too: `with_chorus`, `with_discovery`, `with_time`, with `poll_timed` in the loop (CBUS-13).
- `blocking::Server::on_bus`, `on_can_frame` and `BlockingCanTx`: a CAN node without an async runtime (CBUS-13).
- `Server::with_time`: a CAN node steers its shared clock by the bus's time, or gives it (`chorus` feature, CBUS-5).
- `CanTx::take_tx_stamp`, `TxStamp` and `can::instant_of`: a CAN driver's hardware timestamps (CBUS-5).
- `Server::with_chorus` serves the bus requests of a Chorus node with the same handlers (`chorus` feature, CBUS-3).
- `Server::with_discovery`: a CAN node's heartbeats, plug-and-play node id and bit-rate changes, read with `take_event` (CBUS-2).
- `Server::with_sessions::<0>()` leaves out the link sessions, for a device that serves Chorus only (CBUS-3).
- `MessageRx::addressed` and `PacketSource::addressed` say whom a message was sent to (CBUS-3).
- `CanSink` and `CanSource` take the bus form, `CanFdFraming` for CAN FD: packed frames up to 64 bytes (TR-34).
- `can` module: `CanSink` and `CanSource` over a driver's `CanTx` and `CanRx` halves, hosts told apart by node id (TR-6).
- `PacketSink::write_frame` gets each frame's head bits and priority (`FrameMeta`), with `USES_PRIORITY` for CAN (TR-27).
- `PacketSource::read_frame` (`ReceivedFrame`) and blocking `Server::on_frame` take a frame's out-of-band head bits (TR-27).
- `LinkTable`: a link session per sender with its own pings and timeout; `DeviceLink` is its one-session form (TR-28).
- `Server::with_sessions`: one server for several hosts; replies go only to the caller's session, events to all (TR-28).
- `SessionKey` turns a medium's sender key into the request's `Peer`; `DownReason::Evicted` marks a session taken over (TR-28).
- `SocketSource`, `SocketSink`: a whole UDP socket keyed by sender address; `RxBuffer` and `UdpBuffers` take a host count (TR-28).
- `Server::with_timed`, also on `blocking::Server`: a const-size queue runs requests at a shared time, replying to their session (feature `timed`, API-66).
- `FramedRx::with_slots` reassembles each sender's messages in its own slot; `slot_stats` counts evictions (TR-26).
- `mount::Forwarding`, `ModuleSlot::start_forward`, `start_forward_blocking`, `answer`: use the slot before returning its answer (SRV-66).
- `mount::Outbox::with_queue`: runs a closure with the slot's `BlockingEventQueue`, for the module's `process_bytes` (SRV-66).
- `mount::ModelModule`, `PropertyTable`, `PropertyRefusal`, `ModelError` (feature `model`): serve a mount slot from a `ww_self` model built at run time, its properties' values in a table (SRV-92).
- `Server` and `blocking::Server` call the backend's `global_into_mount` before dispatch (SRV-82).
- `mount::ModuleTraits`, `MODULE_TRAITS_MAX`, `LoadError::TooManyTraits`, `TraitsTooDeep`: global paths reach a loaded module's traits (SRV-82).
- `mount::ModuleSlot`, `Module`, `Linked`, `Outbox`: serve a mount slot from a module in the firmware's process, checked, no heap (SRV-81).
- `udp::UdpPeers::stop_accepting`: no more hosts are handed out, and a new host ends no connection (SRV-75).
- `Server::init`, `LinkTable::init` and `udp_server_init` build a server in place, its session table never on the stack (TR-28).

### Performance

- The async `Server` runs requests in a function of their own: 3.6 KB less flash on Cortex-M0+ (CBUS-3).
- Link messages are decoded and encoded out of line: 200 bytes less stack under a request on Cortex-M0+ (CBUS-3).
- A one-session `LinkTable` skips session lookups and decodes each message in place: 1232 bytes less flash on Cortex-M0+ (TR-28).
- A one-session `Sink` skips its per-host filter: 40 bytes less flash on Cortex-M0+ (TR-28).

### Fixes

- With `LinkConfig::accumulation_time` zero a written message is flushed at the next transmit, without a timer (SRV-117).
- A node without an id answers nothing and still runs requests to All and its groups, was answering anonymously (CBUS-2).
- A node that loses or changes its id drops the waiting `At` requests to that id, was running them (CBUS-2).
- A bus reply no longer delays the next ping of a link session with nothing to flush (CBUS-3).
- A mount slot refuses a request whose seq is in flight already, so its answer reaches one caller (TR-28).
- `ModuleSlot::forward` returns the module's reply `Replied`, so it needs no room in `event_scratch` (SRV-66).
- A deferred urgent reply sent from a sync handler goes out at once on the async `Server` (SRV-42, SRV-66).
- `udp::StdUdpSocket` skips receive errors about one datagram: ICMP `ConnectionRefused`, Windows' too-long datagram (SRV-75).
- With both `log` and `defmt` on, cargo no longer reports `log` as an unused dependency.

### Breaking

- `Sink` (async and blocking) sends a `SerializedEvent`, flushed at once when urgent; `send_reply` is gone (SRV-42, SRV-66).
- `Server` sends a request's events while the dispatcher waits; `blocking::Server` sends each at once; one dispatcher per firmware (SRV-66).
- `LinkConfig::request_context` (SRV-47): a host server that reads request contexts says so in `DeviceInfo`; `LinkConfig::new` sets `false`, struct literals add it. `PeerVersion::model_wire` keeps the host's `ww_client_server` wire version from `LinkSetup::host_model_wire`. Firmware (nucleo_g0b1re release): .text 1008 B smaller for usb_blinky and 892 B for ww_rtt, .bss 16 B and 8 B larger.
- `udp::UdpPeers::accept` takes a datagram buffer (`&mut [u8; UDP_MAX_DATAGRAM_LEN]`) and returns the host's address with its slot; `Shared` and `Direct` carry the address type (`Shared<A, PEERS>`, `Direct<A>`). A fixed slot of a table of several is up without a host: its reads adopt the first one (SRV-69).
- UDP serves several hosts on one port (SRV-68): `UdpSink::new(peers, slot)` / `UdpSource::new(peers, slot)` and `udp_server(config, peers, slot, ..)` take a slot of a `UdpPeers`; pass `&conn, 0` for a `UdpConnection`. `UdpTx` / `UdpRx` / `UdpServer` take the table reference type, `UdpConnection::peer(slot)`.
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- A reply is flushed at once for a request at priority 4 and up (`Priority::URGENT`, EVO-76), read from the request's 3 priority bits; the reserved bit beside them is ignored. Hosts and devices are rebuilt together (`ww_client_server` EVO-76).
- Link setup decides on the wire line, not the crate version (EVO-25): `LinkConfig::new(user_api_version, user_api_wire, api_hash, image_facts, api_model_version)` takes the API root's wire version (pass the API crate's `*_WIRE_VERSION`) and `LinkConfig::user_api_wire: Option<WireVersion>` holds it. A host of the same API crate on the same line connects whatever its crate version; another line, another API or a generated host without a wire version gets `Disconnect(IncompatibleVersion)`; a dynamic host connects as before. `DeviceInfo` carries the wire version, `PeerVersion::wire` keeps the host's. `Version::is_protocol_compatible` is no longer called.
- The device's hello is a packet of its own outside the framer (EVO-23): new `Transmit::Hello(Hello)` (code matching `Transmit` handles it), new `MessageTx::write_hello` (a default writes it framed, `FramedTx` sends the medium's frozen frame); `FramedRx` and `blocking::Server::on_packet` check every packet with `Framing::find_hello` before the framer, so a host whose framer is of another generation is still answered. Packets shorter than the frozen frame take the hello framed.
- UDP: the hello is a datagram of its own outside the framer, without the frame counter (EVO-23, `ww_link::hello::udp`); a host's frozen hello datagram starts link setup and takes over from another host, a hello through the framer no longer does. The setup datagram may be up to `hello::HELLO_FRAME_MAX` (32) bytes.
- RTT and WebSocket: the hello goes outside the framer (EVO-23). `StreamTx::write_hello` writes the frozen stream bytes after what the framer holds; `StreamRx` scans every read for the host's hello before the framer, so a host whose framer is of another generation is understood, and what follows a hello is read anew. `WsTx::write_hello` sends `ww_link::hello::ws` as its own message.
- Frozen hello (EVO-23): `DeviceLink` answers the host's `Message::Hello` with its own hello, then `DeviceInfo` only when every generation matches; a `LinkSetup` after a mismatched hello is refused with `Disconnect(IncompatibleVersion)`, as is a host from before the hello (its bare token). UDP: the datagram that starts link setup may be 24 bytes now (was 16). Wire break: rebuild firmware and hosts together.
- `LinkConfig::new` takes `image_facts: ImageFacts` after `api_hash`, and `LinkConfig` has that field (SRV-56): pass the generated `image_facts()` from beside `api_hash()`, or `ImageFacts::default()` for a hand-written server. What an image chose at build time reaches the host in `DeviceInfo`, outside the API hash.
- Replies follow the request's priority (CLT-50, SRV-42): `Server::handle` (and `blocking::Server`) no longer flush a reply at once when no other request waits; a default-priority reply waits for the accumulation window like every message, a reply to an urgent request is flushed at once. Deferred replies sent through `Server::sink()` do the same (`Sink` implements `MessageSink::send_reply`): before, they always waited for the window.
- `PacketSink` / `PacketSource` (and `blocking::PacketSink`) have an associated `type Framing: ww_link::Framing` (TR-15): `FramedTx` / `FramedRx` / `blocking::Server` frame in the medium's framing instead of always the USB one, so the UDP medium now uses `UdpFraming` (frame prefix, CRC-32 on every message). Implementations add `type Framing = ww_link::UsbFraming;` (or the medium's own). `TxFramer` / `RxFramer` take the framing as a parameter. The UDP medium only takes a datagram with a good CRC as the start of a link setup, so a corrupted one can't take over.
- Link setup token (TR-15): `DeviceLink` echoes the host's token in `DeviceInfo` and `LinkReady`, takes `LinkSetup` only with the token of the last `GetDeviceInfo`, and answers a host without a token with `Disconnect(IncompatibleVersion)`. On every `GetDeviceInfo`, `poll_transmit` first returns the new `Transmit::NewSession`: `Server` and `blocking::Server` call `MessageTx::new_session()` (new, `reset()` by default; `FramedTx` / `StreamTx` start the framer's next session), so a frame being filled and a half-sent message of the previous session are dropped and the reply starts in a fresh frame. Code matching `Transmit` handles the new variant.
- `PeerMeta` has a new field `app_version` (CLT-55): the program's own version from `ClientMeta`, cut to 24 bytes; code building one with a struct literal adds it.

### Features

- `udp::LockedUdpPeers` / `Locked` (feature `std`): a peer table that is `Sync`, so connections accepted from it run on any thread; a slot's source receives straight into its framer (SRV-69).
- `udp::UdpPeers`: each slot keeps the host waiting for it, so new hosts no longer wait for each other or for `accept`; no second connection is ended while one ended for a new host is still going (SRV-69).
- `OwnedFramedTx` / `OwnedFramedRx` (feature `std`): framed media that own their buffers (`FramedTx::owned`, `FramedRx::owned`); `FramedTx` / `FramedRx` take the framer as a type parameter, the borrowing one by default (SRV-69).
- `udp::StdUdpSocket` (feature `std`, SRV-68): a `DatagramSocket` on `std::net::UdpSocket` for any event loop, which tells readiness through `udp::Readiness`.
- `udp::UdpPeers<S, PEERS>` (SRV-68): a link per host address on one socket, a firmware's fixed slots or a host program's `accept()`ed connections.
- `ws::IoSocket` (feature `futures-io`, TR-19): a WebSocket device on any source of futures-io streams.
- `overloaded_reply(request, scratch)` (SRV-12): the `Overloaded` answer of a host server that refuses a request for its load.
- `generic_error_reply` writes its error event in place (`ww_client_server::util::ser_err_event`), without linking `Event`'s serializer (SRV-54).
- `Sink::flush` (async and blocking) is public: firmware sends what waits in the frame now, e.g. after a deferred reply (SRV-42). `DeviceLink::on_flushed` for sinks that flush on their own.
- `DeviceLink::peer_meta()` and `PeerMeta` (CLT-41): who the host said it is in link setup (program, user, host cut to 24 bytes, kind, pid, instance id), set before `LinkEvent::Up`, for firmware that wants to log it. About 90 bytes of RAM in `DeviceLink`.

- `FramedRx::prefix_stats()`: lost, duplicated, reordered and previous-session frames seen so far (UDP, USB with `UsbSeqFraming`).
- `Server::wait_until(at: Option<Instant>)` (SRV-25): `wait()` that also returns when `at` comes, `Ready::is_due()`, so the event loop sleeps until the device's own next deadline (`ObserveState::next_wake`) instead of waking on a fixed tick; `handle` does nothing with a due `Ready`. `Server::now()`, the server's clock.
- `GENERIC_ERROR_SEQ` is `ww_client_server::err_seq::GENERIC` (SRV-22), same value.
- `FramedTx::with_tap` / `FramedRx::with_tap` (and `tap_mut`): frames and messages go to a `ww_tap::Tap` as they cross the medium (TR-14), tx frames at submit time. `FramedTx<'a, P, T = NoTap>` / `FramedRx<'a, P, T = NoTap>`: `new` keeps `NoTap`, whose calls compile away (a G0 USB firmware is the same size).
- The link's message limit is the smaller of the device's and the host's (CLT-55, `DeviceLink::agreed_max_message_len`): `check_send` refuses longer messages, and `Server` / `blocking::Server` answer a request whose reply is over it with `ResponseSerFailed` at `err_seq::REPLY_OVER_LIMIT` (`over_limit_reply`) instead of dropping the reply, so the host fails the call at once with both limits named. Before, the device only kept to the host's limit.
- `DeviceLink::peer_version()` and `PeerVersion` (CLT-55): the user API version the host connected with (crate id cut to 32 bytes, major, minor, patch), kept per session with `PeerMeta::app_version` so that version skew between a device and its hosts can be seen. About 70 bytes of RAM in `DeviceLink`.

### Bug Fixes

- `PeerMeta`'s 24-byte cut no longer slices a `str` with a panic path (CLT-41): the panic's `char` formatting pulled core's unicode tables into every firmware, 6.0 KB of flash on B135 (thumbv7em, opt-level 3).
- UDP: the datagram that starts link setup may be 16 bytes now (was 8), `GetDeviceInfo` carries the 8-byte token (TR-15).
- RTT devices no longer panic on their first request ("Found waker not created by the Embassy executor"): the async
  `Server`'s check for another waiting request polls with the task's own waker instead of a no-op one, which
  embassy-time refuses once the medium waits on a `Timer` (TR-13, broken since TR-12).

### Performance

- `Server::handle` polls its state machine in a function of its own (SRV-55), so a firmware's server task doesn't take in the dispatcher's root and what it calls: Donguru's task was 6.2 KB larger with it inlined.
- Async `Server` flushes replies at once when no other request is already waiting, instead of at the end of the accumulation window; back to back requests still share packets, events written from the main loop keep the window. `DeviceLink::flush_now()` (TR-12). On Donguru (STM32G0B1, USB FS): 64-byte loopback round trips 647/s -> 2000/s, 1 KB 247/s -> 330/s.

### Features

- `ws` feature: WebSocket as a medium, `| kind | payload |` per binary message as the `ws` transport of
  `wire_weaver_client` expects. `ws::WsTx` / `WsRx` (cancel-safe handshake and receive, frames unmasked in place)
  over any `ws::Socket`, sharing it through a `WsConnection`; `WsBuffers` and `ws_server()` returning a ready
  `WsServer`. Handshake and frame headers from the sans-IO parts of `edge-http` / `edge-ws`.
- `udp` feature: UDP as a medium, one `ww_framer` frame per datagram as the `udp` transport of `wire_weaver_client`
  expects. `udp::UdpSink` / `UdpSource` (packet IO for `FramedTx` / `FramedRx`) over any `udp::DatagramSocket`,
  sharing it and the current peer through a `UdpConnection`; one host at a time, adopted when it starts link setup,
  another host takes over the same way. `UdpBuffers` and `udp_server()` returning a ready `UdpServer`.
- `embassy-net` feature: sockets for the enabled media — `ws::EmbassyNetSocket`, a `ws::Socket` on an `embassy-net`
  TCP socket, and `udp::EmbassyNetUdpSocket`, a `udp::DatagramSocket` on an `embassy-net` UDP socket (with a send
  timeout). It no longer enables `ws` by itself, enable `ws` and / or `udp` next to it.
- Handlers get a `wire_weaver::Context` with the request seq, the server's medium (`Server::with_medium()`, same for
  `blocking::Server`) and an `EventWriter` to send events right from the handler. `Server::new()` and
  `blocking::Server::new()` take a second scratch buffer for these events, `RttBuffers` has one more
  `MAX_MESSAGE_LEN` buffer. `sink()` returns an `EventWriter` instead of `(Sink, scratch)`, use it with generated
  `stream_data_ser().<name>_send(.., &mut server.sink())`. `blocking::Sink` implements `BlockingMessageSink` instead
  of `MessageSink`.
- Stream media support: `StreamTx` / `StreamRx` implement `MessageTx` / `MessageRx` over byte level `StreamSink` / `StreamSource` (RTT, UART, TCP, ...), messages are never split across chunks; `transport::stream_overhead()` to size buffers.
- `rtt` feature: RTT (SEGGER Real-Time Transfer) as a medium on top of `rtt-target` channels — `rtt::RttSink` / `RttSource`, `RttConfig` (poll interval, write timeout), `RttBuffers` and `rtt_server()` returning a ready `RttServer`, e.g., alongside `defmt` on another RTT channel.
- First version: `no_std`, allocation-free device side — sans-IO `DeviceLink`, async `Server` with `wait()` / `handle()` for a user-owned event loop, and `blocking::Server`.
