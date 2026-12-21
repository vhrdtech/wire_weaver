# Changelog

## Unreleased

### Breaking

- `ChorusMessage::At` has its time `t` as a `UnixMicros<u64>`, was a `ww_si::Second`: other bytes (EVO-106).

### Features

- `tests/evolution.rs` checks the API against its snapshot on every commit (TEST-46).
- New crate: `ChorusMessage`, one bus message per kind, with `ChorusTarget` and `ChorusError` (CBUS-1).
- `Table`, what a node serves of its bus, with `Groups` and `each_size` (CBUS-3).
- `Node` runs bus requests through a generated server: groups, ranks, `WriteEach`, syncs and replies (CBUS-3).
- `Node` keeps `AT` requests until their shared time (CBUS-3).
