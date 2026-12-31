## Unreleased

### Breaking

- `arm` returns `Granted`: the time in force, and whether the outputs stay on without the program (SRV-122).
- `Ended::Lost` no longer means a missed ping, which is `TimeOver`; `Stopped` means that a person ended it (SRV-122).
- `EndRecord` has `kept` and `steps`; `ArmState` has the time in force and how long ago it changed (SRV-122).

### Features

- Module `calls`: item ids and arguments of the trait's calls, for clients, hubs and devices (SRV-122).
- Wire version w1.0, with a snapshot: from now on the trait only gets compatible additions (SRV-122, EVO-116).
- New crate: the trait `Arming`, whose level goes to its safe values when a program's pings stop (SRV-122).
