# Changelog

## Unreleased

### Features

- New crate: `ChorusMessage`, one bus message per kind, with `ChorusTarget` and `ChorusError` (CBUS-1).
- `Table`, what a node serves of its bus, with `Groups` and `each_size` (CBUS-3).
- `Node` runs bus requests through a generated server: groups, ranks, `WriteEach`, syncs and replies (CBUS-3).
