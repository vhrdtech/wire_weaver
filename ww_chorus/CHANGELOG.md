# Changelog

## Unreleased

### Features

- New crate: `ChorusMessage`, one bus message per kind, with `ChorusTarget` and `ChorusError` (CBUS-1).
- `Table`, what a node serves of its bus, with `Groups` and `each_size` (CBUS-3).
- `Node` runs bus requests through a generated server: groups, ranks, `WriteEach`, syncs and replies (CBUS-3).
- `Node` keeps `AT` requests until their shared time; the time in `ChorusMessage::At` is a `UnixMicros<u64>` (CBUS-3).
