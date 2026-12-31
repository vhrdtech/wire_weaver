# ww_registry_c changelog

## Unreleased

### Features

- Properties of every integer type, `double`, texts and enums, with the common units and prefixes by symbol (SRV-126).
- `ww_method_with` registers a function with up to four typed arguments and a return value (SRV-126).
- `ww_stream` and `ww_push_f32` stream numbers from any context; a full queue drops and counts (SRV-126).
- `ww_start_serial` and `ww_start_udp` serve a serial line and UDP datagrams (SRV-126).
- `just registry-c` builds the static library for five kinds of core; the firmware gives `ww_port_panic` (SRV-126).
- `WW_DUPLICATE_STREAM` (11) reports one stream registered under two names (SRV-124).
- The feature `live`, on by default, has streams and observing; a library without it is smaller (SRV-124).
- `ww_run` runs the methods in the loop; `ww_method_in_interrupt` registers one that can't wait (SRV-126).
- `ww_registry.h`: `bool` and `float` properties and methods without arguments, served over USB packets (SRV-126).

### Fixes

- An observed text is copied under `ww_port_lock` and hashed outside it, so interrupts wait less (SRV-126).

### Breaking

- `WW_APP_LEN` and `WW_ITEM_LEN` are larger: compile the firmware again with the new header (SRV-126).
