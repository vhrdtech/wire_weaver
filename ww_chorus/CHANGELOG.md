# Changelog

## Unreleased

### Features

- `discovery::roster::Roster`, `allocator::IdAllocator`, `bit_rate::BitRateSwitch`, `request`: the host's sans-IO discovery side (CBUS-2).
- `discovery::NodeDiscovery`: a node's sans-IO heartbeat, plug-and-play node id, roll-call answer and conflicts (CBUS-2).
- `ChorusMessage::Heartbeat`, kind 10: a node's 64-bit heartbeat; re-exports `ww_chorus_api` (CBUS-2).
- New crate: `ChorusMessage`, one bus message per kind, with `ChorusTarget` and `ChorusError` (CBUS-1).
