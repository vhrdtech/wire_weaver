# Changelog

## Unreleased

### Breaking

- `IdAllocator` never gives node id 63, and gives a former host's id last (CBUS-27).
- `Role` gains `lasting`: set it to `&[]` in a table written by hand (CBUS-26).
- A node ignores a lasting change sent to it alone that nobody waits for: ask for a reply (CBUS-26).
- `set_node_id` and `set_bit_rate` need a sender with a node id and a `seq` other than 0 (CBUS-26).
- `set_bit_rate` gives `Event::TryBitRate`, and `SetBitRate` only after `request::keep_bit_rate` (CBUS-25, EVO-121).
- `ChorusMessage` gains `Host`: an exhaustive `match` needs an arm for it; older nodes skip it (EVO-122).
- `Event` gains `OwnIdHeard`: log or ignore it (CBUS-27).
- `IdAllocator::handle` and `resolve` take the time first; feed heartbeats to `IdAllocator::heard` (CBUS-27).
- `time`: the time master is the time leader, `TimeMaster` is `TimeLeader`, `Mastership` is `Leadership` (STD-51).
- `NodeConfig` gains `serial`: set it to the text of the board's USB serial number, or `None`.
- `NodeTime` and `TimeLeader` take a `Candidate`, was a `NodeId`, and `poll_at` only the time (STD-51).
- A better clock takes over after `time::HOLD` (5 s), not at once; the lowest unique-id hash wins ties (STD-51).
- `NodeDiscovery::new` and `Event::NodeId` take a `KeptId`: a node stores who gave its id too (CBUS-17).
- `NodeConfig` gains `id_policy`; `request::set_node_id` takes an `IdOrigin` (CBUS-17).
- `BitRateSwitch` runs a whole switch, `SwitchOutcome` replaces `SwitchStatus`; `NodeDiscovery::due` and `sleep` take the node's clock (CBUS-16).
- `Event::TryBitRate` and `ReturnBitRate` replace `SwitchBitRate`: firmware stores only `SetBitRate`'s bit rates (CBUS-16).
- `ChorusMessage` gains `Bulk`: an exhaustive `match` needs an arm for it (CBUS-7).
- `ChorusMessage::At` has its time `t` as a `UnixMicros<u64>`, was a `ww_si::Second`: other bytes (EVO-106).

### Features

- `NodeDiscovery::movable`: a node with a movable id and one bit rate takes less flash (CBUS-2).
- `keep_bit_rate` passes a lock that closed since its trial began (CBUS-25, CBUS-26).
- `request::refusal` tells why a node refused a node id or a bit rate, as a `BoardRefusal` (CBUS-27).
- `IdAllocator::expect` and `withdraw`: the table follows a board that a person gives an id (CBUS-27).
- `HostPresence::may_send` and `roll_call_due`: a starting host settles its node id in about 100 ms (CBUS-27).
- `Node::receive_anonymous` takes a message whose sender has no node id (CBUS-26).
- `NodeDiscovery::with_lock`, feature `lock`: a locked node keeps its node id and bit rate (CBUS-26).
- `NodeTime::set_leaders` lists the time leaders a node may follow; feature `time-limits` (CBUS-25).
- `NodeTime::set_step_max` refuses larger time steps while a leader is followed; feature `time-limits` (CBUS-25).
- `discovery::host::HostPresence` announces a host, follows the others and settles node id and allocator role (CBUS-27).
- `BoundedClock::read` tells the bus's time also in a node with a time of its own; `BusClock::overhear` (TR-51).
- `time::Divisor`: exact division by a fixed number without a division; reading the shared clock uses it (CBUS-23).
- `time::BoundedClock`: a shared clock that tells how far it may be from the bus's time (CBUS-23).
- `BusClock` has `lead` and `doubt`, which tell a clock about a change of the time leader; both do nothing by default (CBUS-23).
- `schedule::SlotItem`: a property with a slot; it writes the message that publishes a value (CBUS-23).
- `schedule::SlotItem::write_head` writes the first bytes of a publication, which tell its property (CBUS-23).
- `schedule`: the table of a bus schedule, with the slots of a group member and its hash (CBUS-23).
- `is_publication` tells a publication from every other bus message by its first bits (TR-54).
- `time::SYNC_PRIORITY`: the sync goes out at priority 6, was 7; nodes take it at any, so versions mix (CBUS-5).
- `time`: `NodeTime::on_buses` and `TimeLeader::on_buses` follow and give the time on several buses, and pass it on between them (TR-49).
- `Node::forget_if` takes out waiting requests by their bytes, for the end of a hold (SRV-118).
- `caller::CallTable`: a node asks other nodes without IO or an allocator; its storage is the caller's (CLT-130).

### Fixes

- A board with a slow heartbeat has long enough to confirm its id: `allocator::unconfirmed_for` (CBUS-27).
- The host that hands out node ids is always listed, so its role no longer flaps with nine hosts (CBUS-27).
- One stray or false heartbeat no longer takes a node's id: only a second one does (CBUS-27).
- On several buses the copies of one heartbeat or announcement count once in a conflict (CBUS-27, TR-49).
- False allocation requests no longer fill the allocator's table: unconfirmed boards expire after 5 s (CBUS-27).
- `time::BoundedClock`: a leader that restarts with another time stays out of its slots until the others follow (CBUS-23).
- A time leader of a minute waits `HOLD` again also after a takeover from a silent leader (STD-51).
- A leader whose sync line or PC went gives the bus to a better clock after `HOLDOVER`: `TimeSource::Free` (STD-51).
- A PC that comes back steers the bus again through a node that followed it: `Steer::quality` (STD-51).
- A node learns its rate again when the one it knows fits no pair of syncs (STD-51).
- The slot size of a fixed type with padding inside is exact, by the new shrink_wrap (P2401#22dec-2059).
- `Node::missed_syncs` counts no missed sync when a requester starts again at number 0 (CBUS-3).
- `Roster` asks for node info again until it is answered also after a reboot or another API hash (CBUS-2).
- `Roster::silent` drops a board as soon as it answers under a node id of its own (CBUS-17).

### Features

- `bulk`: the messages of a transfer to many nodes, and `BulkReceiver`, a node's part, sans-IO (CBUS-7).
- The boards choose the bus's time leader: `Leadership`, takeover within `TAKEOVER`, no flapping (STD-51).
- `BusClock::line_at`: a time leader sends the line its clock slews to, not the slew (STD-51).
- `time::SlewClock`: a `BusClock` that slews to a new leader's time without a jump (STD-51).
- `Roster` can stop reading node infos, takes those read elsewhere and gets other request ids at run time (CBUS-22).
- `time::NodeTime`: a node follows the bus's time leader, or is it; `TimeLeader` alone for a host, `BusClock` for the firmware's clock (CBUS-5).
- `ChorusMessage::TimeSync`, kind 11: the shared time from the bus's time leader (CBUS-5).
- A fixed node id never moves: `Event::IdConflict`, `NodeDiscovery::conflict`, `RosterEvent::Silent` and `Roster::silent` show two boards on one (CBUS-17).
- A bit-rate switch that a node refuses or does not commit to leaves every node at the old bit rates (CBUS-16).
- `Roster::first_seq` starts a host's request ids elsewhere than at 1, so two hosts don't mix answers (CBUS-2).
- `Roster::read_info` asks one online node for its info.
- `Roster::listen_only`: a roster that reads no node info by itself, only a roll call's answers.
- `discovery::roster::Roster`, `allocator::IdAllocator`, `bit_rate::BitRateSwitch`, `request`: the host's sans-IO discovery side (CBUS-2).
- `discovery::NodeDiscovery`: a node's sans-IO heartbeat, plug-and-play node id, roll-call answer, conflicts and staged bit-rate switch (CBUS-2).
- `ChorusMessage::Heartbeat`, kind 10: a node's 64-bit heartbeat; re-exports `ww_chorus_api` (CBUS-2).
- `NodeConfig::can_run_at`: a node refuses bit rates its controller can't run at, before the bus switches (CBUS-2).
- One `GroupId`, `ww_chorus_api`'s, for groups and memberships (CBUS-2).
- `tests/evolution.rs` checks the API against its snapshot on every commit (TEST-46).
- New crate: `ChorusMessage`, one bus message per kind, with `ChorusTarget` and `ChorusError` (CBUS-1).
- `Table`, what a node serves of its bus, with `Groups` and `each_size` (CBUS-3).
- `Node` runs bus requests through a generated server: groups, ranks, `WriteEach`, syncs and replies (CBUS-3).
- `Node` keeps `AT` requests until their shared time (CBUS-3).
- `Node::forget_own` drops the waiting requests to the node alone, for a node that loses its id (CBUS-2).
