---
level: advanced
---

# Boards and benchmarks

These examples build for microcontrollers. Each directory of `examples_mcu/` is a project of its own, outside the
repository's Cargo workspace, so it builds from its own directory. The boards need a [[debug probe]] and `probe-rs`. The
QEMU projects need `qemu-system-arm` and no board at all.

A connected device can be inspected with the [command line tool](../basic/command_line.md): `ww list`, then
`ww introspect`.

When a firmware is short of flash or RAM for code, linker relaxation on RISC-V saves about 10 %. On very small
targets, a byte-wise `memcpy` saves about 320 bytes, at a cost: see
[code size on small CPUs](../serdes/code_size_hot_paths.md#build-settings).

--8<-- "docs/generated/examples/boards.txt"
