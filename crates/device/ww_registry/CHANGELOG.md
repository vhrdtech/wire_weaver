# ww_registry changelog

## Unreleased

### Features

- `Registry::stream` serves the numbers of a `static` `Stream` in batches at a set rate; a full queue counts drops (SRV-124).
- Clients observe every property: a changed cell reaches them without firmware code, also in a slot (SRV-124).
- `Frozen::poll(now, is_here, out)` sends replies, changed properties, and batches; `poll_async` does so for async servers (SRV-124).
- `FrozenModule` keeps the time by the clock given to `Registry::freeze_module(clock)` (SRV-124).
- `FrozenModule` sends a changed property again when the slot's parent refused the update (SRV-124).
- One stream under two names is a setup error, `DuplicateStream` (SRV-124).
- The feature `live`, on by default, has streams and observing; a firmware without it is 10 KB smaller (SRV-124).
- `Registry`: an API built at start from `static` cells and functions, with units, ranges and docs, without a heap (SRV-123).
- `Frozen` serves it as the whole device, blocking or async, and `FrozenModule` in a mount slot (SRV-123).
- A method runs in the firmware's loop, by `Runner::run`; `method_in_interrupt` runs it where the server is polled (SRV-123).
- After a mistake at registration the device serves the property `setup_error`, which names the item in words (SRV-123).

### Fixes

- The model names exact_units 0.3.4, which the crate is built from.
- A range of decimal numbers has its exponent as `i8` in the model, as a generated server's (SRV-123).
