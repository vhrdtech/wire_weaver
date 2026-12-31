# Changelog

## Unreleased

### Features

- The hold has room for a time sync that waits when it begins: 661 µs at 500 kbit/s and 2 Mbit/s (CBUS-23).
- `ScheduleTable::sync_guard` and `message::frame_head`, for a node that sends by the table (CBUS-23).
- New crate (CBUS-23): `Plan` and `ScheduleTable` of a CAN schedule, with `frame_time` from `wire_weaver_client`, in `const`.
