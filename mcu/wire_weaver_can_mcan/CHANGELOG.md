# wire_weaver_can_mcan changelog

## Unreleased

### Breaking

- `McanCan::new` takes no `FdCanInstance`: drop the argument, the driver knows its instance (CBUS-3).

### Features

- `McanCan::with_timestamps` stamps received frames by the FDCAN's counter, for the bus's time (CBUS-5).
- `McanCan::reconfigure` sends the queued frames, then sets filters or bit timing for a new node id or bit rate (CBUS-2).
- A frame waits at most `SEND_TIMEOUT` for the bus, so a node alone on it keeps serving its other links (TR-6).
- `set_filters` rejects frames for other nodes in the controller, on the STM32G0 and H7 (CBUS-3).
- `McanCan`, `McanTx`, `McanRx`: the `ww_device::can` medium on mcan's FDCAN driver for STM32 G0 and H7 (TR-6).
