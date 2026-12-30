# ww_registry changelog

## Unreleased

### Features

- `Registry`: an API built at start from `static` cells and functions, with units, ranges and docs, without a heap (SRV-123).
- `Frozen` serves it as the whole device, blocking or async, and `FrozenModule` in a mount slot (SRV-123).
- A method runs in the firmware's loop, by `Runner::run`; `method_in_interrupt` runs it where the server is polled (SRV-123).
- After a mistake at registration the device serves the property `setup_error`, which names the item in words (SRV-123).
