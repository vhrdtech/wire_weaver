# arming

Levels armed through the trait `Arming` (SRV-122), end to end: generated servers on the async and the blocking
`ww_device::Server`, on a clock set by hand.

`tests/it` starts the `ww` binary: `ww arm` with a program that is killed, against a machine on a real WebSocket.
