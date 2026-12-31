# tx_waits

Tests of the waits of a CAN node's frames (TR-50): the trait `ww_chorus_api::TxWaits` read and reset by a client, and
`ww_device::can::waits` on the simulated bus of `ww_can_sim` with other nodes, a failed attempt and a bus-off.

The bookkeeping alone, against a made-up controller, is tested in `crates/device/ww_device/src/tests/can_waits.rs`.
