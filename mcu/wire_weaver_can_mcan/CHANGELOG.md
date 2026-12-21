# wire_weaver_can_mcan changelog

## Unreleased

### Features

- `set_filters` rejects frames for other nodes in the STM32H7's controller (CBUS-3).
- `McanCan`, `McanTx`, `McanRx`: the `ww_device::can` medium on mcan's FDCAN driver for STM32 G0 and H7 (TR-6).
