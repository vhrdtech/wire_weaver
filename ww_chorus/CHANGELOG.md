# Changelog

## Unreleased

### Features

- `ChorusMessage::Heartbeat`, kind 10: a node's 64-bit heartbeat; re-exports `ww_chorus_api` (CBUS-2).
- New crate: `ChorusMessage`, one bus message per kind, with `ChorusTarget` and `ChorusError` (CBUS-1).
