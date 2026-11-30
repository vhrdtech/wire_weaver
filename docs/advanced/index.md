---
level: advanced
---

# Advanced

The Advanced part covers every option behind the defaults of the Basic part, and when to pick each one. Read it when
a default is not enough. A type may need to be smaller, or a value may change too fast to poll. Another process may
serve the API instead of a device.

The part assumes the Basic part: an [[API trait]], its [[server]] and [[client]], and the `ww` tool. Its chapters stand more on
their own than the Basic ones, so you can read the one you need. Every page in this part has the Advanced badge.

## Chapters

| Chapter | What it teaches |
|---|---|
| [Types in depth](../serdes/derive.md) | Derive in depth, size assumptions, types in an API, special types, layouts, `Series`, the showcase, use cases, and reading the wire format from C. |
| [The API in depth](../api/methods.md) | Methods and their arguments, constants, properties, traits, arrays and keyed arrays, handlers, large messages, optional items, errors, several requests at once, effects, claims, tracks, introspection, the dynamic client and JSON. |
| [Streams and observing](../api/streams.md) | Streams, observing values at rate, batching, running totals, compression and streams that lose nothing, shown on a motor controller. |
| [Settings and flash](settings_store.md) | Settings kept across a reboot, and flash that survives a power cut. |
| [In a process, a service, a slot](in_process.md) | The same API as a plain Rust trait, as a service on the PC, mounted from elsewhere, and loaded as a wasm module. |
| [Units in depth](../std_library/units_in_the_model.md) | Units in the API model, points, indices, rounding, magnitudes, run-time units, numbers, dates and versions. |
| [Evolution in depth](../evolution/versions.md) | Versions and `#[since]`, the rules for types, APIs and settings, the checker at every commit, snapshots, hosts of several wire lines and the crate layers. |
| [Transport in depth](usb_inside.md) | The link layer, the framer, following a reboot, capturing traffic, and the hub that shares a device. |
| [Standard library in depth](../std_library/ww_dfu.md) | Firmware updates, recording, counters, device time, analog signals, block devices and bus slaves. |
| [Tools in depth](choosing_a_device.md) | Choosing a device, a project's `ww.toml`, more of the Python package, and the viewer. |

When a chapter leaves a question about the bytes or the cost, the [Nomicon](../nomicon/index.md) answers it.
