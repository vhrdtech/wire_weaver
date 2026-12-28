---
level: nomicon
---

# The crates of this repository

This repository holds layers 4 and 5 of [the stack](layers.md). The generated table of every crate, with its layer
and description, is [`CRATES.md`]; the groups below say what each crate is for.

## Layer 4: API description

These crates describe an API without running it. An [[API crate]] depends on `ww_api` only, so it builds for any target
and pulls in no runtime.

| Crate | What it does |
|-------|--------------|
| `ww_api` | Everything an API crate needs: the prelude with the derive macros, `shrink_wrap`, `ww_error` and `ww_version`, and the `api_doc` markers. |
| `wire_weaver_derive` | `#[ww_trait]` and `#[ww_api_root]`, which turn an API trait into a documented Rust trait and version constants, and `ww_codegen!` and `ww_impl!`, which generate the server and client code. |
| `wire_weaver_core` | The code generator behind the macros: it parses an API's source and its dependencies into an AST, then emits server, client and type code. |
| `ww_self` | The API model as a WireWeaver type. A device sends it as introspection data; snapshots and the dynamic client read it. See [the API model](model_bundle.md). |
| `ww_snapshots` | Finds the API snapshot of a crate by name and version: in embedded sets, the per-user cache, Cargo's sources or a fetch. |
| `wire_weaver_evolution` | The evolution checker: compares an API crate with its saved snapshots and says which version position to bump. |
| `ww_can_schedule` | The table of a time-triggered CAN schedule, computed in a `const` from what the bus API declares, and the time a CAN frame takes. |
| `ww_lz4` | A streaming LZ4 block encoder for `no_std` and no allocator, used for compressed introspection data and streams. |

## Layer 5: the device side

These crates run in firmware: `no_std`, no allocator, and big state in a `static`.

| Crate | What it does |
|-------|--------------|
| `wire_weaver` | The runtime that generated servers and clients use: the server traits, the handler `Context`, result types. It re-exports `ww_api`. |
| `ww_client_server` | The request and event encoding that every server and client speaks. See [Requests and events](wire_request.md). |
| `ww_device` | The device side of a link: a sans-IO state machine and async and blocking servers, with RTT, WebSocket, UDP and `embassy-net` behind features. |
| `ww_stream` | Counted and reliable streams, observed properties and their stores. |
| `ww_settings`, `ww_settings_derive` | A power-cut safe settings store in NOR flash, with `#[derive(Settings)]`. |
| `ww_timebase` | The device clock API and time synchronization types. |
| `ww_trace_context` | W3C trace context, as requests carry it. |
| `mcu/wire_weaver_usb_embassy` | The USB device class on embassy-usb. |
| `mcu/ww_ecc_flash` | A NOR flash wrapper for STM32 that reads a word with an uncorrectable ECC error as zeros instead of faulting. |

## Layer 5: links and transports

These crates carry messages between a [[client]] and a [[server]]. Generated code does no IO, so the same API runs over any
of them.

| Crate | What it does |
|-------|--------------|
| `ww_link` | The link layer: version and buffer-size exchange before data flows, keep-alive pings, an explicit disconnect with a reason. |
| `ww_framer` | Packs many small messages into one packet and splits a big one across several. |
| `ww_byte_stream` | The connection preamble and message framing over byte streams such as TCP or a serial port. |
| `ww_local_socket` | Local sockets for programs on one computer: user-only Unix sockets and named pipes. |
| `ww_dns_sd` | Announces WebSocket servers on the local network over DNS-SD. |
| `ww_can_sim` | A simulated CAN bus for tests, with its faults and bit times. |
| `ww_chorus_decode` | Shows a capture of a CAN bus as Chorus messages by name, for [`ww bus decode`](../reference/cli/bus.md#ww-bus-decode). |
| `ww_tap` | The tap hook: a transport reports its frames, messages and link events to it, for capture and decoding. |

## Layer 5: the host side

These crates run on a computer. A host can be a [[client]] of a device, a [[server]] with an API of its own, or both.

| Crate | What it does |
|-------|--------------|
| `wire_weaver_client` | The client runtime: the event loop, the generated clients' backend, the dynamic client that needs no generated code, and the host transports (USB, RTT, WebSocket, UDP, local socket, in-process). |
| `wire_weaver_server` | The host server: one API served to many clients at once, on any async runtime. |
| `ww_calloop` | The host server on a calloop event loop. |
| `ww_hub`, `ww_hub_api` | The hub: one process per user that holds the devices and serves every program on the computer. |
| `ww_clock_sync` | Fits each device's clock against the host's and steers it onto UTC. |
| `wire_weaver_py` | The Python module: talks to any device, with its API built at run time from introspection data. |
| `wire_weaver_cli` | The generic `ww` commands and the registry a binary assembles them with. |
| `ww_plugin` | What an executable `ww` plugin (`ww-NAME`) needs. |
| `ww_connect_cli` | What the command line of a device shows while it connects: a spinner, a list of devices to choose from, the time of each phase. |
| `stm32_dfu_host` | A host for the STM32 system bootloader's USB DFU. |
| `shrink_wrap_c` | Builds the C runtime of the wire format and checks it against the Rust crate. |
| `wire_weaver_tool` | The egui viewer, described in [The viewer](../dev_tool.md). |

## Layer 5: examples, tests and support

| Folder | What it holds |
|--------|---------------|
| `examples/` | Paired crates: `<name>_api` with the trait and types, and `<name>` with the server and client. [Examples](../examples/examples.md) lists them. |
| `examples_mcu/` | Firmware per board (STM32G0, STM32H7, RP2350) and the QEMU benches for instruction counts and flash size. Each is its own workspace. |
| `tests/` | One integration test crate per feature, each with a `<name>_api` companion. `tests_common` runs a generated server in a thread against the real host event loop. |
| `tests/conformance` | The wire-format [conformance matrix](../serdes/conformance.md). |
| `tests/layers_lint` | The check of the layer map. |
| `fuzz/` | The fuzz targets of the framer, the link, introspection and series. |
| `ww_book` | Assembles this book: it copies the pages of the sibling repositories into `docs/`. |
| `wire_weaver_client_benchmarks` | Measures where a connection's time goes. |

The next chapter, [Inside shrink_wrap](../serdes/wire_format.md), starts at layer 0: how values are laid out in bytes.
