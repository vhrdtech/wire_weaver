# Changelog

## Unreleased

### Breaking

- `Heartbeat` gains `fixed`, its uptime has 23 bits; `set_node_id` takes an `IdOrigin` (CBUS-17).

### Features

- `TimeQuality::EXPLICIT`, 0: of the time master chosen by configuration (STD-51).
- `TimeSync` with `TimeQuality`: the bus's shared time from its master, in one classic CAN frame (CBUS-5).
- `Allocator::id_conflict`: a board reports that another one uses its fixed node id (CBUS-17).
- `BusNode::switch_step` with `SwitchStep`: commit, keep or call off a staged bit-rate switch, on trial for `SWITCH_TRIAL` (CBUS-16).
- New crate: `Heartbeat`, `NodeInfo`, the `BusNode` and `Allocator` roles (gids 56-57) and their `args` (CBUS-2).
