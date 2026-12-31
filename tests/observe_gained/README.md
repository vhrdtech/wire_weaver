# observe_gained

Tests what a property that gains `+observe` on its wire line means for clients and devices of the two revisions
(EVO-118), end to end on the simulated WebSocket and tokio's paused clock. A client of the old revision uses a device
of the new one, and a client of the new revision uses devices that observe fewer properties, or none, also because the server leaves them out with `not_observed` (SRV-132).
Its API is `observe_gained_api`, a module per revision.
