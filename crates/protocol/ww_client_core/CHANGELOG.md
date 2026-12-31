# ww_client_core changelog

## Unreleased

### Breaking

- `Received` has the variant `SessionRestarted`: call `LinkTx::greet_again` on it where you match every variant (CLT-124).
- The feature `lifecycle` is gone: `signs` alone gives `Feeding` (SRV-118).

### Fixes

- `LinkRx` tells when a late older hello restarted the device's session, `LinkTx` greets again, five times at most (CLT-124).
- `LinkRx::on_bytes`: a long answer still coming in is a sign of life (SRV-120).
- A device that never says it is ready ends link setup at the deadline, whatever the peer timeout (CLT-124).

### Features

- Feature `signs`: `Feeding` without hold requests, for programs that arm levels; `lifecycle` turns it on (SRV-122).
- Feature `lifecycle`: `Feeding`, when a holder gives its next sign of life, `FEEDS_PER_TIME` in a hold time (SRV-118).
- `LinkRx::set_peer_timeout`: how long a device may be silent, `None` for no limit; `PEER_TIMEOUT` is public (CLT-123).
- `LinkRx::handle` reads a device's info as `DeviceInfo` or as the shorter `DeviceBrief`, by `DeviceAnswer` (CLT-14).
- `earliest`: the earlier of two points in time, for a caller with several timers (CLT-14).
- `Requests::deadlines`: who waits, each with when its time is over (CLT-14).
- Feature `web`: a browser page's clock, `web_time::Instant`, as the time of a link (CLT-56).
- `LinkTx` and `LinkRx`: the host side of a link for PC and firmware (CLT-118).
- `Requests` and `SeqNumbers`: the request table, over a PC's maps or firmware's arrays (CLT-118).
