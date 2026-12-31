# WireWeaver for Arduino

[`src/WireWeaver.h`](src/WireWeaver.h) is a thin C++ layer over the C interface
[`ww_registry.h`](../../crates/device/ww_registry_c/include/ww_registry.h). A sketch registers its variables and functions in
`setup()` and calls `WireWeaver.poll()` in `loop()`. The functions run there too, and during `delay()` on SAMD, STM32,
and Renesas boards; others have `WireWeaver.delay()`.

The library can't be installed in the Arduino IDE yet: it has no transport for a board and no compiled library
(SRV-127 in [FEATURES.md](../../FEATURES.md)). `tests/run_time_registry` compiles the header and serves a sketch on a
PC.
