# ww_registry_c

> The C interface of [`ww_registry`](../ww_registry/README.md): a device API built at start from C variables and functions

[`include/ww_registry.h`](include/ww_registry.h) is the interface. Memory comes from the caller, calls are
synchronous, errors are numbers, and the medium is bytes in and out: USB packets, a serial line or UDP.

`just registry-c` builds the static library for Cortex-M0+, M3, M4F, M33F and RV32IMC. The firmware gives it a lock and
a panic handler, `ww_port_lock`, `ww_port_unlock` and `ww_port_panic`.

See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture and
[documentation](https://vhrdtech.github.io/wire_weaver) for a guide.
