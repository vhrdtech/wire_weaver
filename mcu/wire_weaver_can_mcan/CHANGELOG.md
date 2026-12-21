# wire_weaver_can_mcan changelog

## Unreleased

### Breaking

- `McanCan::new` takes no `FdCanInstance`: drop the argument, the driver knows its instance (CBUS-3).

### Features

- `set_filters` rejects frames for other nodes in the controller, on the STM32G0 and H7 (CBUS-3).
- `McanCan`, `McanTx`, `McanRx`: the `ww_device::can` medium on mcan's FDCAN driver for STM32 G0 and H7 (TR-6).
