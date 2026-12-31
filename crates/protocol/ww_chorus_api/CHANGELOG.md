# Changelog

## Unreleased

### Breaking

- `BusNode::set_bit_rate` is on trial for `SWITCH_TRIAL`: confirm it with the new `keep_bit_rate` (CBUS-25, EVO-121).
- `keep_bit_rate` is refused in the first `KEEP_WAIT`, 50 ms, of the trial: send it later (CBUS-25).
- `NodeInfo` gains `serial`, the board's USB serial number: code that builds a `NodeInfo` sets it.
- `Heartbeat` gains `fixed`, its uptime has 23 bits; `set_node_id` takes an `IdOrigin` (CBUS-17).

### Features

- `BusNode::switch_bit_rate` has the effect `reset` beside `edit`: it drops the link (CBUS-26).
- `HostHeartbeat` and `HostId`: the announcement of a host with its roles (CBUS-27).
- `SlotSchedule`: an optional trait for a node's schedule hash, sending state and slot counts (CBUS-23).
- `ScheduleHash`: the type a node serves the hash of its schedule with (CBUS-23).
- `TxWaits`: an optional trait that shows how long a node's CAN frames wait, for each priority (TR-50).
- `NodeInfoOwned::serial_text`: the serial number to show, the unique id in hex without one.
- `TimeQuality::EXPLICIT`, 0: of the time leader chosen by configuration (STD-51).
- `TimeSync` with `TimeQuality`: the bus's shared time from its leader, in one classic CAN frame (CBUS-5).
- `Allocator::id_conflict`: a board reports that another one uses its fixed node id (CBUS-17).
- `BusNode::switch_step` with `SwitchStep`: commit, keep or call off a staged bit-rate switch, on trial for `SWITCH_TRIAL` (CBUS-16).
- New crate: `Heartbeat`, `NodeInfo`, the `BusNode` and `Allocator` roles (gids 56-57) and their `args` (CBUS-2).
