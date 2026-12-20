---
level: nomicon
---

# Compact global paths

`CompactVersion` is the short form of a global path: the trait's id in the
[ww_global registry](https://github.com/vhrdtech/ww_base/tree/main/ww_global) and its crate's version numbers, all of
them `UNib32`. In the table of [Paths](addressing_paths.md#what-a-path-costs), `Clock::now` takes 7 bytes this way, 23
with `GlobalFull`.

## Ids by size

Every public trait of `ww_stdlib` has one id, keyed `crate::Trait`, in one number space with the few framework crates
that have one: `ww_log` is 0, `wire_weaver_usb_link` 512, `ww_client_server` 513. The API traits of vhrdtech and
romixlab projects take ids the same way, and so do the framework's test fixtures. Small numbers are shorter on the
wire, so the ranges follow the encoded size:

| Ids      | Size      | For                                                                                  |
|----------|-----------|--------------------------------------------------------------------------------------|
| 0-7      | 1 nibble  | `ww_log` (the crate) and `ww_log::LogDefmt` only; 2-7 are kept free                  |
| 8-63     | 1 byte    | the device contract and common IO: firmware and board info, identity, firmware update, clock, indication, GPIO, UART, I2C, SPI, CAN, ADC, PWM; a project's traits sent in hot bus frames |
| 64-511   | 1.5 bytes | all other reusable traits and a project's other API traits; 144-151 hold the device contract read rarely: last reset, user info, counters, firmware inventory |
| 512-1023 | 2 bytes   | link and protocol crates; the framework's test fixtures                              |
| 1024-4095 | 2 bytes  | reserved for registered traits of other projects                                     |
| 2^30     | 5.5 bytes | `ww_log::LogText`, the first id of 11 nibbles: a text log spends far more per record than on the id |

## Where ids come from

Ids are assigned by hand in `ww_global/wire_weaver_gid.json` of [ww_base](https://github.com/vhrdtech/ww_base), and
nowhere else. Code never carries the number: the codegen looks a trait's id up by its crate and trait name and emits
`<TRAIT>_COMPACT_GID`. Moving a trait to another module, reordering traits or adding a sibling changes nothing.

- A rename or a move to another crate keeps the id; the old name goes into `aliases`.
- An id is never reused: a removed trait is marked `retired`.
- `assigned_ids.lock` keeps every id ever assigned, and a test checks it.
- A repository with registered traits checks that each still exists: WireWeaver's `tests/global_ids` does it for its
  framework crates and test fixtures.

A trait sent in hot frames of a shared bus gets an id up to 63, one byte on the wire. A trait outside these projects
has no id yet: it is reached by `GlobalFull`, or by the absolute path of a device the host knows.
- `ww api check` reports a trait whose id changed or disappeared as a breaking change.

## How a server answers

A `GlobalCompact` path is resolved like a `GlobalFull` one. The trait is found by its id wherever it sits in the API
tree, and the requested version must be protocol compatible. An id the device doesn't know, a crate's id or an
incompatible version is answered with `ErrorKind::TraitNotFound`.

A [[server]] that serves it by itself spends 64 bytes of flash and about 170 instructions more than for an absolute path
on a Cortex-M3. `examples_mcu/mcu_qemu/src/bin/global_paths.rs` measures both.

## What a host sends

The host prefers the compact form. A global call to a trait the registry knows goes out with its id, whether the
[[client]] asked for `GlobalFull` or not. A device built before the trait had an id answers `TraitNotFound`. The client
then sends the same [[request]] again with `GlobalFull` and keeps using it for that trait for the rest of the [[connection]].

The tap decoder, `ww monitor --layer api` and `ww explain` name compact calls through the registry and decode them
from the trait's [[snapshot]].
