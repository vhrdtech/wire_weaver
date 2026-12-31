# Crates

[![CI](https://github.com/vhrdtech/wire_weaver/actions/workflows/ci.yml/badge.svg)](https://github.com/vhrdtech/wire_weaver/actions/workflows/ci.yml) [![Book](https://img.shields.io/badge/book-ww.vhrd.tech-blue)](https://ww.vhrd.tech/)
[![crates.io](https://img.shields.io/crates/v/ww_quantity)](https://crates.io/crates/ww_quantity)
[![docs.rs](https://img.shields.io/docsrs/ww_quantity)](https://docs.rs/ww_quantity)
[![spirit level](.github/spl-badge.svg)](https://spl.vhrd.tech/tiers/big/)
[![crates.io](https://img.shields.io/crates/v/ww_connect_cli)](https://crates.io/crates/ww_connect_cli)
[![docs.rs](https://img.shields.io/docsrs/ww_connect_cli)](https://docs.rs/ww_connect_cli)
[![crates.io](https://img.shields.io/crates/v/ww_can_schedule)](https://crates.io/crates/ww_can_schedule)
[![docs.rs](https://img.shields.io/docsrs/ww_can_schedule)](https://docs.rs/ww_can_schedule)
[![crates.io](https://img.shields.io/crates/v/ww_chorus)](https://crates.io/crates/ww_chorus)
[![docs.rs](https://img.shields.io/docsrs/ww_chorus)](https://docs.rs/ww_chorus)
[![crates.io](https://img.shields.io/crates/v/ww_chorus_api)](https://crates.io/crates/ww_chorus_api)
[![docs.rs](https://img.shields.io/docsrs/ww_chorus_api)](https://docs.rs/ww_chorus_api)
[![crates.io](https://img.shields.io/crates/v/ww_chorus_decode)](https://crates.io/crates/ww_chorus_decode)
[![docs.rs](https://img.shields.io/docsrs/ww_chorus_decode)](https://docs.rs/ww_chorus_decode)
[![crates.io](https://img.shields.io/crates/v/ww_arming)](https://crates.io/crates/ww_arming)
[![crates.io](https://img.shields.io/crates/v/ww_client_core)](https://crates.io/crates/ww_client_core)
[![crates.io](https://img.shields.io/crates/v/ww_clock_fit)](https://crates.io/crates/ww_clock_fit)
[![docs.rs](https://img.shields.io/docsrs/ww_arming)](https://docs.rs/ww_arming)
[![docs.rs](https://img.shields.io/docsrs/ww_client_core)](https://docs.rs/ww_client_core)
[![docs.rs](https://img.shields.io/docsrs/ww_clock_fit)](https://docs.rs/ww_clock_fit)
[![crates.io](https://img.shields.io/crates/v/ww_registry)](https://crates.io/crates/ww_registry)
[![crates.io](https://img.shields.io/crates/v/ww_registry_c)](https://crates.io/crates/ww_registry_c)
[![crates.io](https://img.shields.io/crates/v/ww_sketch)](https://crates.io/crates/ww_sketch)
[![docs.rs](https://img.shields.io/docsrs/ww_registry)](https://docs.rs/ww_registry)
[![docs.rs](https://img.shields.io/docsrs/ww_registry_c)](https://docs.rs/ww_registry_c)
[![docs.rs](https://img.shields.io/docsrs/ww_sketch)](https://docs.rs/ww_sketch)

This page lists the crates of the root workspace. The first table links each published crate to crates.io and docs.rs. The second gives every crate's layer from `layers.toml` and the description from its `Cargo.toml`. spirit_level checks both: a published crate without a badge, or a row that differs from the manifests, fails `spl check`. [Architecture](https://ww.vhrd.tech/architecture/) groups the crates by what they do.

## Published crates

| Crate | crates.io | docs.rs |
|---|---|---|
| `wire_weaver` | [![crates.io](https://img.shields.io/crates/v/wire_weaver)](https://crates.io/crates/wire_weaver) | [![docs.rs](https://img.shields.io/docsrs/wire_weaver)](https://docs.rs/wire_weaver) |
| `wire_weaver_cli` | [![crates.io](https://img.shields.io/crates/v/wire_weaver_cli)](https://crates.io/crates/wire_weaver_cli) | [![docs.rs](https://img.shields.io/docsrs/wire_weaver_cli)](https://docs.rs/wire_weaver_cli) |
| `wire_weaver_client` | [![crates.io](https://img.shields.io/crates/v/wire_weaver_client)](https://crates.io/crates/wire_weaver_client) | [![docs.rs](https://img.shields.io/docsrs/wire_weaver_client)](https://docs.rs/wire_weaver_client) |
| `wire_weaver_core` | [![crates.io](https://img.shields.io/crates/v/wire_weaver_core)](https://crates.io/crates/wire_weaver_core) | [![docs.rs](https://img.shields.io/docsrs/wire_weaver_core)](https://docs.rs/wire_weaver_core) |
| `wire_weaver_derive` | [![crates.io](https://img.shields.io/crates/v/wire_weaver_derive)](https://crates.io/crates/wire_weaver_derive) | [![docs.rs](https://img.shields.io/docsrs/wire_weaver_derive)](https://docs.rs/wire_weaver_derive) |
| `wire_weaver_evolution` | [![crates.io](https://img.shields.io/crates/v/wire_weaver_evolution)](https://crates.io/crates/wire_weaver_evolution) | [![docs.rs](https://img.shields.io/docsrs/wire_weaver_evolution)](https://docs.rs/wire_weaver_evolution) |
| `wire_weaver_server` | [![crates.io](https://img.shields.io/crates/v/wire_weaver_server)](https://crates.io/crates/wire_weaver_server) | [![docs.rs](https://img.shields.io/docsrs/wire_weaver_server)](https://docs.rs/wire_weaver_server) |
| `ww_api` | [![crates.io](https://img.shields.io/crates/v/ww_api)](https://crates.io/crates/ww_api) | [![docs.rs](https://img.shields.io/docsrs/ww_api)](https://docs.rs/ww_api) |
| `ww_byte_stream` | [![crates.io](https://img.shields.io/crates/v/ww_byte_stream)](https://crates.io/crates/ww_byte_stream) | [![docs.rs](https://img.shields.io/docsrs/ww_byte_stream)](https://docs.rs/ww_byte_stream) |
| `ww_calloop` | [![crates.io](https://img.shields.io/crates/v/ww_calloop)](https://crates.io/crates/ww_calloop) | [![docs.rs](https://img.shields.io/docsrs/ww_calloop)](https://docs.rs/ww_calloop) |
| `ww_client_server` | [![crates.io](https://img.shields.io/crates/v/ww_client_server)](https://crates.io/crates/ww_client_server) | [![docs.rs](https://img.shields.io/docsrs/ww_client_server)](https://docs.rs/ww_client_server) |
| `ww_clock_sync` | [![crates.io](https://img.shields.io/crates/v/ww_clock_sync)](https://crates.io/crates/ww_clock_sync) | [![docs.rs](https://img.shields.io/docsrs/ww_clock_sync)](https://docs.rs/ww_clock_sync) |
| `ww_device` | [![crates.io](https://img.shields.io/crates/v/ww_device)](https://crates.io/crates/ww_device) | [![docs.rs](https://img.shields.io/docsrs/ww_device)](https://docs.rs/ww_device) |
| `ww_dns_sd` | [![crates.io](https://img.shields.io/crates/v/ww_dns_sd)](https://crates.io/crates/ww_dns_sd) | [![docs.rs](https://img.shields.io/docsrs/ww_dns_sd)](https://docs.rs/ww_dns_sd) |
| `ww_framer` | [![crates.io](https://img.shields.io/crates/v/ww_framer)](https://crates.io/crates/ww_framer) | [![docs.rs](https://img.shields.io/docsrs/ww_framer)](https://docs.rs/ww_framer) |
| `ww_hub` | [![crates.io](https://img.shields.io/crates/v/ww_hub)](https://crates.io/crates/ww_hub) | [![docs.rs](https://img.shields.io/docsrs/ww_hub)](https://docs.rs/ww_hub) |
| `ww_hub_api` | [![crates.io](https://img.shields.io/crates/v/ww_hub_api)](https://crates.io/crates/ww_hub_api) | [![docs.rs](https://img.shields.io/docsrs/ww_hub_api)](https://docs.rs/ww_hub_api) |
| `ww_json` | [![crates.io](https://img.shields.io/crates/v/ww_json)](https://crates.io/crates/ww_json) | [![docs.rs](https://img.shields.io/docsrs/ww_json)](https://docs.rs/ww_json) |
| `ww_link` | [![crates.io](https://img.shields.io/crates/v/ww_link)](https://crates.io/crates/ww_link) | [![docs.rs](https://img.shields.io/docsrs/ww_link)](https://docs.rs/ww_link) |
| `ww_local_socket` | [![crates.io](https://img.shields.io/crates/v/ww_local_socket)](https://crates.io/crates/ww_local_socket) | [![docs.rs](https://img.shields.io/docsrs/ww_local_socket)](https://docs.rs/ww_local_socket) |
| `ww_can_schedule` | [![crates.io](https://img.shields.io/crates/v/ww_can_schedule)](https://crates.io/crates/ww_can_schedule) | [![docs.rs](https://img.shields.io/docsrs/ww_can_schedule)](https://docs.rs/ww_can_schedule) |
| `ww_lz4` | [![crates.io](https://img.shields.io/crates/v/ww_lz4)](https://crates.io/crates/ww_lz4) | [![docs.rs](https://img.shields.io/docsrs/ww_lz4)](https://docs.rs/ww_lz4) |
| `ww_plugin` | [![crates.io](https://img.shields.io/crates/v/ww_plugin)](https://crates.io/crates/ww_plugin) | [![docs.rs](https://img.shields.io/docsrs/ww_plugin)](https://docs.rs/ww_plugin) |
| `ww_self` | [![crates.io](https://img.shields.io/crates/v/ww_self)](https://crates.io/crates/ww_self) | [![docs.rs](https://img.shields.io/docsrs/ww_self)](https://docs.rs/ww_self) |
| `ww_settings` | [![crates.io](https://img.shields.io/crates/v/ww_settings)](https://crates.io/crates/ww_settings) | [![docs.rs](https://img.shields.io/docsrs/ww_settings)](https://docs.rs/ww_settings) |
| `ww_settings_derive` | [![crates.io](https://img.shields.io/crates/v/ww_settings_derive)](https://crates.io/crates/ww_settings_derive) | [![docs.rs](https://img.shields.io/docsrs/ww_settings_derive)](https://docs.rs/ww_settings_derive) |
| `ww_snapshots` | [![crates.io](https://img.shields.io/crates/v/ww_snapshots)](https://crates.io/crates/ww_snapshots) | [![docs.rs](https://img.shields.io/docsrs/ww_snapshots)](https://docs.rs/ww_snapshots) |
| `ww_stream` | [![crates.io](https://img.shields.io/crates/v/ww_stream)](https://crates.io/crates/ww_stream) | [![docs.rs](https://img.shields.io/docsrs/ww_stream)](https://docs.rs/ww_stream) |
| `ww_tap` | [![crates.io](https://img.shields.io/crates/v/ww_tap)](https://crates.io/crates/ww_tap) | [![docs.rs](https://img.shields.io/docsrs/ww_tap)](https://docs.rs/ww_tap) |
| `ww_timebase` | [![crates.io](https://img.shields.io/crates/v/ww_timebase)](https://crates.io/crates/ww_timebase) | [![docs.rs](https://img.shields.io/docsrs/ww_timebase)](https://docs.rs/ww_timebase) |
| `ww_trace_context` | [![crates.io](https://img.shields.io/crates/v/ww_trace_context)](https://crates.io/crates/ww_trace_context) | [![docs.rs](https://img.shields.io/docsrs/ww_trace_context)](https://docs.rs/ww_trace_context) |

## Every crate

<!-- spirit-level:crates -->
| Crate | Layer | Description |
|---|---|---|
| [`wire_weaver_core`](crates/model/wire_weaver_core) | model | Core types, AST and codegen of wire_weaver - API code generator for microcontrollers |
| [`wire_weaver_derive`](crates/model/wire_weaver_derive) | model | Derive macros of wire_weaver - API code generator for microcontrollers |
| [`wire_weaver_evolution`](crates/model/wire_weaver_evolution) | model | WireWeaver evolution checker: compares an API crate with its saved snapshots and tells which version position to bump. |
| [`ww_api`](crates/model/ww_api) | model | What a WireWeaver API crate needs to describe an API: the macros, the markers and the wire format's prelude, without the runtime |
| [`ww_can_schedule`](crates/model/ww_can_schedule) | model | The table of a time-triggered CAN schedule and the time a CAN frame takes, for firmware consts and hosts |
| [`ww_json`](crates/model/ww_json) | model | JSON and TOML for any WireWeaver API: values to and from serde_json and toml_edit, and a JSON Schema of every argument, result, property and stream item, guided by the API model |
| [`ww_lz4`](crates/model/ww_lz4) | model | Streaming LZ4 block encoder for no_std and no alloc: one standard LZ4 block per chunk, history kept across chunks |
| [`ww_quantity`](crates/model/ww_quantity) | model | ww_si quantities known only from introspection data: units, values, text input and conversion for dynamic WireWeaver clients |
| [`ww_self`](crates/model/ww_self) | model | WireWeaver AST describing API and data types, can also be serialized using ShrinkWrap for introspection |
| [`ww_snapshots`](crates/model/ww_snapshots) | model | API snapshots of WireWeaver crates found by crate name and version: embedded sets, the per-user cache, Cargo's sources on disk and a fetch, each file verified against what the device sent |
| [`wire_weaver`](crates/protocol/wire_weaver) | protocol | WireWeaver is a wire format and API code generator for resource constrained systems. |
| [`ww_arming`](crates/protocol/ww_arming) | protocol | The trait Arming: a program arms a level of a device, whose outputs go safe when its pings stop |
| [`ww_chorus`](crates/protocol/ww_chorus) | protocol | Chorus, the bus API on Data1: requests to all nodes, a group or one node, and their replies |
| [`ww_chorus_api`](crates/protocol/ww_chorus_api) | protocol | Chorus's own bus roles: node discovery, node info and plug-and-play node ids |
| [`ww_chorus_decode`](crates/protocol/ww_chorus_decode) | protocol | Decodes a capture of a CAN bus with Chorus: each message with its nodes, role, item and values by name |
| [`ww_client_core`](crates/protocol/ww_client_core) | protocol | The host side of a WireWeaver link without IO, clock or allocation: link setup, pings, timeouts and requests. |
| [`ww_client_server`](crates/protocol/ww_client_server) | protocol | Client-server API model data types for both no_std and std. |
| [`ww_clock_fit`](crates/protocol/ww_clock_fit) | protocol | Fits one clock against another from timestamp pairs, in integers without alloc: the estimator of WireWeaver's clock sync |
| [`ww_framer`](crates/protocol/ww_framer) | protocol | Packs many small WireWeaver messages into one packet or splits a big one across several |
| [`ww_link`](crates/protocol/ww_link) | protocol | WireWeaver is a wire format and API code generator for resource constrained systems. |
| [`ww_stream`](crates/protocol/ww_stream) | protocol | Counted and reliable WireWeaver streams: positions, loss accounting, acknowledgements, stores, backfill |
| [`ww_tap`](crates/protocol/ww_tap) | protocol | Link tap: the hook a transport reports frames, messages and link events of a WireWeaver link to |
| [`ww_timebase`](crates/protocol/ww_timebase) | protocol | Device clock and time synchronisation data types and API |
| [`ww_trace_context`](crates/protocol/ww_trace_context) | protocol | W3C trace context types as WireWeaver requests carry them |
| [`shrink_wrap_c`](crates/device/shrink_wrap_c) | device | Builds the shrink_wrap C99 runtime and checks it against the Rust crate (SW-43). |
| [`ww_byte_stream`](crates/device/ww_byte_stream) | device | WireWeaver over byte streams: the connection preamble and message framing |
| [`ww_device`](crates/device/ww_device) | device | WireWeaver device side: sans-IO link state machine and event loop building blocks, no_std and no alloc (feature model: a host's run-time mount module, with alloc) |
| [`ww_registry`](crates/device/ww_registry) | device | A device API built at start with a few calls, no macro and no heap: properties on static cells, methods as functions, units from the types |
| [`ww_registry_c`](crates/device/ww_registry_c) | device | The C interface of ww_registry: a device API built at start from C variables and functions |
| [`ww_settings`](crates/device/ww_settings) | device | Power-cut safe settings store for devices: a struct of fields with defaults, kept as an evolvable shrink_wrap record in NOR flash |
| [`ww_settings_derive`](crates/device/ww_settings_derive) | device | #[derive(Settings)] for ww_settings groups |
| [`ww_sketch`](crates/device/ww_sketch) | device | Prototypes in a few lines: cells, methods and plots of a sketch, served beside its blocking loop |
| [`wire_weaver_client`](crates/host/wire_weaver_client) | host | WireWeaver is a wire format and API code generator for resource constrained systems. |
| [`wire_weaver_server`](crates/host/wire_weaver_server) | host | WireWeaver host server: many connections to one API, on any async runtime |
| [`ww_calloop`](crates/host/ww_calloop) | host | WireWeaver host server on a calloop event loop: its clock, TCP and UDP listeners |
| [`ww_can_sim`](crates/host/ww_can_sim) | host | Simulated CAN and CAN FD bus for tests: arbitration, bit times on tokio's paused clock, and bus faults |
| [`ww_clock_sync`](crates/host/ww_clock_sync) | host | Host clock sync for WireWeaver devices: fits each device's clock against the host's and steers it onto UTC (ww_timebase::Clock) |
| [`ww_dns_sd`](crates/host/ww_dns_sd) | host | Announces WireWeaver WebSocket servers on the LAN over DNS-SD as _wireweaver._tcp |
| [`ww_hub`](crates/host/ww_hub) | host | The ww hub: one process per user that holds WireWeaver devices and serves every program (SRV-13) |
| [`ww_hub_api`](crates/host/ww_hub_api) | host | API of the ww hub: the per-user process that holds devices and serves every program (SRV-13) |
| [`ww_local_socket`](crates/host/ww_local_socket) | host | WireWeaver over local sockets: user-only Unix sockets and named pipes, the holders handover |
| [`stm32_dfu_host`](crates/tools/stm32_dfu_host) | tools | Host for the STM32 system bootloader's USB DFU (DfuSe) in Rust on nusb: list, read the memory layout, erase, write with read-back verify, jump to flash |
| [`wire_weaver_benchmarks`](crates/tools/wire_weaver_benchmarks) | tools | Benchmarks of wire_weaver: what the authorization hook costs a call in the same process |
| [`wire_weaver_cli`](crates/tools/wire_weaver_cli) | tools | The generic commands of the WireWeaver command line tool, and the registry a binary assembles them with |
| [`wire_weaver_client_benchmarks`](crates/tools/wire_weaver_client_benchmarks) | tools | Benchmarks of wire_weaver_client: where a connect's time goes, step by step |
| [`wire_weaver_py`](crates/tools/wire_weaver_py) | tools | Python module talking to any WireWeaver device, with its API built at runtime from introspection data |
| [`ww_book`](crates/tools/ww_book) | tools | Assembles the WireWeaver book: copies the pages of the repositories it takes by git into docs/ |
| [`ww_connect_cli`](crates/tools/ww_connect_cli) | tools | Connecting from a command line: a spinner, a list to choose one of several devices from, the time of each phase |
| [`ww_plugin`](crates/tools/ww_plugin) | tools | Device arguments and the protocol an executable ww plugin (ww-NAME) needs, without the ww hub |
| [`alias_paths_api`](tests/alias_paths_api) | runtime | Test API naming types only through aliases of another crate, its local trait reached by path, used by tests/serve_trait |
| [`alias_paths_types`](tests/alias_paths_types) | runtime | Type aliases over ww_si and standalone_units, used by tests/alias_paths_api without depending on their crates |
| [`args_evolution`](tests/args_evolution) | runtime | Tests EVO-22 (arguments that evolve): trailing defaulted arguments and #[flatten] struct arguments, through the generated and dynamic clients |
| [`args_evolution_api`](tests/args_evolution_api) | runtime | API of the argument-evolution tests (EVO-22): trailing arguments with defaults and a #[flatten] struct argument |
| [`arming`](tests/arming) | runtime | Tests of levels armed through the trait Arming (SRV-122), on a clock set by hand and through the client library and the hub |
| [`arming_api`](tests/arming_api) | runtime | Test API of tests/arming: a machine whose levels are armed through the trait Arming (SRV-122) |
| [`array_of_streams`](tests/array_of_streams) | runtime | Tests array_of_streams_api's server dispatch: nested arrays of sub-traits, each with a stream and an array of streams |
| [`array_of_streams_api`](tests/array_of_streams_api) | runtime | Test API of tests/array_of_streams: nested arrays of sub-traits, each with a stream and an array of streams |
| [`array_vec`](tests/array_vec) | runtime | Tests owned no-alloc lists (shrink_wrap::ArrayVec, EVO-103) through api check, snapshots and generated code |
| [`array_vec_api`](tests/array_vec_api) | runtime | Owned no-alloc lists (shrink_wrap::ArrayVec, EVO-103) in struct fields and every position of an API |
| [`bench_supply`](examples/bench_supply) | runtime | Client of the bench supply example device, and the device simulated on a PC, over WebSocket and over the ww hub for the pytest bench |
| [`bench_supply_api`](examples/bench_supply_api) | runtime | API of the bench supply example device: output channels with voltage and current limits, an output switch that refuses, and the errors a script can act on |
| [`bench_supply_py`](examples/bench_supply_py) | runtime | wire_weaver_py as an extension module, built by maturin, for the bench supply example's pytest bench (EX-19). |
| [`blinky`](examples/blinky) | runtime | Client of the blinky example device, and the device simulated on a PC over WebSocket |
| [`blinky_api`](examples/blinky_api) | runtime | API of the blinky example device: an LED turned on and off, the first device of the book |
| [`blinky_device`](examples/blinky_device) | runtime | The blinky example device: one server for the simulated device on a PC and the firmware of every board |
| [`blinky_dyn_py`](examples/blinky_dyn_py) | runtime | Python scripts of the blinky example, with wire_weaver_py of this checkout as the `wire_weaver` module |
| [`blinky_evolved`](examples/blinky_evolved) | runtime | The blinky example after a change: the new host, and firmware of both versions simulated on a PC |
| [`blinky_py`](examples/blinky_py) | runtime | Python wheel of the blinky example client |
| [`board_peers`](tests/board_peers) | runtime | Tests the async client of firmware (CLT-14): dropped calls, full slots, timeouts, lost links, and two boards that call each other on CAN |
| [`board_peers_api`](tests/board_peers_api) | runtime | Test API of tests/board_peers: two boards that call each other, with a method answered later (CLT-14) |
| [`board_sim`](tests/board_sim) | runtime | Harness of the tests of firmware clients: tasks and a clock without real time, a line that can be cut, a node on a simulated CAN bus |
| [`book_examples`](tests/book_examples) | runtime | The examples catalogue of the book: its pages, and the checks that keep it complete |
| [`book_outputs`](tests/book_outputs) | runtime | Golden outputs of the book's examples: a test writes what a reader would see into docs/generated/ and fails when the file is stale |
| [`book_protocol`](tests/book_protocol) | runtime | Golden outputs of the Nomicon's protocol chapters: request and stream bytes, and a credit sink's exchange |
| [`boot_api`](examples/boot_api) | runtime | API of the bootloader example: a main board hands out the firmware image of a smaller one, piece by piece |
| [`boot_loader`](examples/boot_loader) | runtime | The bootloader example: fetches a firmware image from a main board over a serial line, with the blocking client for firmware |
| [`bounded`](tests/bounded) | runtime | Tests bounded lists and strings (MaxLen, SW-19) through generated server and client code |
| [`bounded_api`](tests/bounded_api) | runtime | Bounded lists and strings (MaxLen, SW-19) in every position of an API |
| [`calloop_server`](tests/calloop_server) | runtime | Tests of ww_calloop (SRV-70): wire_weaver_server on a calloop loop, WebSocket and UDP clients, shutdown |
| [`can_cli`](tests/can_cli) | runtime | The ww binary on a CAN bus, end to end: a joint board behind an in-process wire, opened by a registered interface (TEST-48) |
| [`can_schedule_tools`](tests/can_schedule_tools) | runtime | Tests of ww bus schedule against nodes on a simulated bus (CBUS-23) |
| [`can_schedule_tools_api`](tests/can_schedule_tools_api) | runtime | Test API of tests/can_schedule_tools: nodes with and without SlotSchedule (CBUS-23) |
| [`capture`](examples/capture) | runtime | The logic analyzer example simulated on a PC over WebSocket, and its host side |
| [`capture_api`](examples/capture_api) | runtime | API of the logic analyzer example: a counted stream of edges, a reliable recording and batched observing |
| [`capture_py`](examples/capture_py) | runtime | Python scripts of the logic analyzer example, with wire_weaver_py of this checkout as the `wire_weaver` module |
| [`cfg_variants`](tests/cfg_variants) | runtime | Tests #[cfg] enum variants (DER-8) across a host and a firmware build with different features |
| [`cfg_variants_api`](tests/cfg_variants_api) | runtime | An API with #[cfg] enum variants (DER-8); tests/cfg_variants_narrow_api has the firmware's narrower build |
| [`cfg_variants_narrow_api`](tests/cfg_variants_narrow_api) | runtime | The firmware build of the #[cfg] enum variants API (DER-8): same source as cfg_variants_api, without wide/float |
| [`checker_padding`](tests/checker_padding) | runtime | A field added into padding bits, as the evolution checker allows it, read back both ways from real bytes (book: Inside the checker). |
| [`chorus`](tests/chorus) | runtime | Tests of the Chorus node runtime (CBUS-3): the generated table, and nodes on the simulated CAN bus |
| [`chorus_bus_api`](tests/chorus_bus_api) | runtime | A bus API (CBUS-1): roles with ww_global ids, groups and sync points of a #[chorus_bus] root |
| [`chorus_node_api`](tests/chorus_node_api) | runtime | Test APIs of tests/chorus: a joint and a torso board on the bus of chorus_bus_api (CBUS-3) |
| [`client_docs`](tests/client_docs) | runtime | deny(missing_docs) check that the generated std client has a doc on every public item (TEST-47) |
| [`client_docs_api`](tests/client_docs_api) | runtime | Fixture for the generated std client's own doc comments (TEST-47): a root method and an undocumented nested level |
| [`client_routes`](tests/client_routes) | runtime | Tests streams, observed properties and sinks of the async client of firmware (CLT-127, CLT-128, CLT-129) |
| [`client_routes_api`](tests/client_routes_api) | runtime | Test API of tests/client_routes: every kind of stream, observed property and sink (CLT-127, CLT-128, CLT-129) |
| [`common_detail`](tests/common_detail) | runtime | Tests typed common-error details (API-80) through a generated server and the generated client |
| [`common_detail_api`](tests/common_detail_api) | runtime | A device's common-error detail type (API-80) and a mounted stand-in trait that refuses with it |
| [`common_error`](tests/common_error) | runtime | Tests common errors (STD-16) through a generated server, the generated client and the dynamic client |
| [`common_error_api`](tests/common_error_api) | runtime | An API error enum with the common errors first (STD-16), and a method returning CommonError alone |
| [`conformance`](tests/conformance) | runtime | Wire-format conformance matrix (TEST-23): every case of corpus.json through every consumer. |
| [`conformance_api`](tests/conformance_api) | runtime | Types of the wire-format conformance matrix (TEST-23), one property per case type. |
| [`conformance_py`](tests/conformance_py) | runtime | The conformance matrix's Python consumer (TEST-23): wire_weaver_py as an extension module, built by maturin. |
| [`connect_cli`](tests/connect_cli) | runtime | A command line that connects to one of three made-up devices through ww_connect_cli, and its tests at a terminal |
| [`connection_memory`](tests/connection_memory) | runtime | Tests of the memory a connection holds at a high message limit (SRV-107), counted by an allocator |
| [`connection_memory_api`](tests/connection_memory_api) | runtime | API of the connection memory tests (SRV-107): small calls, long messages both ways, a stream of long items |
| [`console`](examples/console) | runtime | The console example: a simulated device whose shell output goes out as a compressed counted stream, and its host side |
| [`console_api`](examples/console_api) | runtime | API of the console example: a shell's text output sent as a counted stream, compressed by the device |
| [`consts`](tests/consts) | runtime | Tests const items (API-36): served from the server's consts impl, read by clients once per connection |
| [`consts_api`](tests/consts_api) | runtime | Test API with const items (API-36), used by tests/consts |
| [`counted_stream_api`](tests/counted_stream_api) | runtime | Framework-only fixture (R10): a 2-level indexed resource (group[] -> item[]) with one counted event stream at the leaf, for examples_mcu/mcu_qemu's qemu-counted-stream (dispatch cost of counted streams and credit sinks through a nested resource array, API-20's qemu-global-paths is the sibling bench for global trait paths) |
| [`credit_sink`](tests/credit_sink) | runtime | Tests credit-based flow control for sinks (API-28) end to end |
| [`credit_sink_api`](tests/credit_sink_api) | runtime | Test API of tests/credit_sink: plain and credit-controlled sinks, used to test the credit protocol (API-28) |
| [`cross_version`](tests/cross_version) | runtime | Tests cross-version calls (API-20, CLT-10) through global trait paths after a wire-incompatible API change |
| [`cross_version_api`](tests/cross_version_api) | runtime | The new, wire-incompatible version 0.4.0 of the API in tests/cross_version_old_api |
| [`cross_version_old_api`](tests/cross_version_old_api) | runtime | The old version 0.3.0 of cross_version_api, as already-deployed firmware would run it |
| [`customary`](tests/customary) | runtime | Tests the Mars Climate Orbiter case (STD-72) end to end: unit conversion through the generated and dynamic clients |
| [`customary_api`](tests/customary_api) | runtime | The Mars Climate Orbiter case (STD-72): an API reporting a customary unit a client must convert |
| [`default_client`](tests/default_client) | runtime | CLT-39: a command line client built with wire_weaver_client's default features, which reaches a device the hub holds |
| [`derive_compile_fail`](tests/derive_compile_fail) | runtime | Compile-fail tests of wire_weaver_derive's bundle and version macros (EVO-91), of #[derive(Settings)]'s wire line (EVO-99) of a computed slot (CLT-117) and of constant answers (SRV-121), with trybuild. |
| [`dev_dep_alias_api`](tests/dev_dep_alias_api) | runtime | Test API whose local trait names aliased types, the crate they expand to a dev-dependency only |
| [`dev_dep_paths_api`](tests/dev_dep_paths_api) | runtime | Wire types whose source_bundle! and wire_version! reach ww_version through ww_api, a dev-dependency aside. |
| [`dispatch_golden`](tests/dispatch_golden) | runtime | TEST-31: golden reply bytes of the dispatcher, frozen like the wire-format conformance corpus. |
| [`dispatch_golden_api`](tests/dispatch_golden_api) | runtime | Test API of TEST-31 (golden reply bytes of the dispatcher): one resource of every kind, used by tests/dispatch_golden. |
| [`dissector`](examples/dissector) | runtime | Client of the packet dissector example, and the device simulated on a PC over WebSocket |
| [`dissector_api`](examples/dissector_api) | runtime | API of the packet dissector example: flows a host finds by their key instead of their index |
| [`dns_sd`](tests/dns_sd) | runtime | Tests ww_dns_sd's responders end to end (TR-32), against a second mdns-sd daemon and a fake Avahi over D-Bus |
| [`docs_highlight`](tests/docs_highlight) | runtime | Checks the docs site's vendored WireWeaver highlighter (DOC-11) against the ww_lsp Cargo.lock pins. |
| [`door_lock`](examples/door_lock) | runtime | One door lock API used through the generated client and by a plain local struct, with one call site |
| [`door_lock_api`](examples/door_lock_api) | runtime | API of the door lock example: one API used through a device and as a plain Rust trait in the same process |
| [`dynamic`](tests/dynamic) | runtime | Dynamic client against code generated by #[derive_shrink_wrap] and ww_codegen!: same bytes on the wire, calls into a generated server |
| [`dynamic_api`](tests/dynamic_api) | runtime | Test API of the dynamic client tests: every kind of type the dynamic serializer supports, methods, properties and a sub-trait array |
| [`embedded_client`](tests/embedded_client) | runtime | Tests the generated client of firmware (CLT-14) on a simulated line: calls, errors, timeouts, lost packets, versions and reconnects |
| [`embedded_client_api`](tests/embedded_client_api) | runtime | Test API of tests/embedded_client: calls, properties, errors, arrays and a later revision for a client of firmware (CLT-14) |
| [`encoded`](tests/encoded) | runtime | Tests constant answers made by a build script (SRV-121) against the ordinary encoder |
| [`encoded_api`](tests/encoded_api) | runtime | Test API with constant answers (SRV-121), used by tests/encoded and the flash budget |
| [`fan_api`](tests/fan_api) | runtime | A second API crate with a unit of its own named like one of quantities_api's, for unit identity tests (UNIT-7) |
| [`flash_budget_api`](tests/flash_budget_api) | runtime | APIs of the flash budget of a server (TEST-30): a floor and variants with more resources of one kind each |
| [`foc_observe_api`](examples/foc_observe_api) | runtime | The motor demo's 25 kHz FOC level as an API root, for the observe cell benches of examples_mcu |
| [`follow_reboot`](tests/follow_reboot) | runtime | CLT-21 test harness: a simulated device reboots into an updater that speaks no WireWeaver, takes a new image there and boots it |
| [`follow_reboot_api`](tests/follow_reboot_api) | runtime | Test API of tests/follow_reboot (CLT-21, CLT-34): node() and reboot(into), the shape of a real update node's BootControl::reboot(Updater), without depending on ww_dfu. |
| [`generics`](tests/generics) | runtime | Generic user types in an API (API-43) through generated server and client code, introspection data and the dynamic client |
| [`generics_api`](tests/generics_api) | runtime | Generic user types in an API (API-43): type and const parameters, generic enums, a lifetime next to a parameter, and type aliases |
| [`global_boot_api`](tests/global_boot_api) | runtime | Test traits of CLT-10/API-20/SRV-53 (global trait paths): used by tests/cross_version instead of a ww_stdlib crate, one implemented (Boot), one never implemented (Missing). |
| [`global_fixture_api`](tests/global_fixture_api) | runtime | Test trait of TEST-31 (GlobalFull/GlobalCompact dispatch): used by tests/dispatch_golden instead of ww_user_info, a property with a const next to it, reached on a global path. |
| [`global_ids`](tests/global_ids) | runtime | Checks the ww_global registry against this repository: framework traits have ids, registered traits exist (API-20, SRV-61). |
| [`global_paths_api`](tests/global_paths_api) | runtime | Framework-only fixture for the global trait path dispatch bench (API-20, R10): a local trait at index 0 and ww_timebase::Clock (a real ww_global id) at index 1, used by examples_mcu/mcu_qemu qemu-global-paths |
| [`host_server`](tests/host_server) | runtime | Tests of the host server (SRV-12): many clients on one API, calls side by side, pumps, limits, shutdown, byte streams (TR-19), UDP (SRV-69) |
| [`host_server_api`](tests/host_server_api) | runtime | Test API of the host server (SRV-12), exercised by tests/host_server |
| [`hub`](tests/hub) | runtime | Device tunnels through the ww hub (SRV-29): several clients of one in-process device, each through its own tunnel |
| [`hub_api`](tests/hub_api) | runtime | Test API of tests/hub: a device several clients share through the ww hub (SRV-29), with resources one of them can claim |
| [`hub_pytest_device`](tests/hub_pytest_device) | runtime | Hosts the ww hub and in-process test devices for wire_weaver_py's pytest tests (TOOL-18), no real hardware needed |
| [`hub_pytest_device_api`](tests/hub_pytest_device_api) | runtime | Test API root for hub_pytest_device (TOOL-18): one shared counter property read and written through the ww hub |
| [`hub_reconnect`](tests/hub_reconnect) | runtime | Tests of clients reconnecting when their ww hub goes (CLT-40), hub handover (SRV-30) and the device list (CLT-96) |
| [`hub_reconnect_api`](tests/hub_reconnect_api) | runtime | API of the hub reconnect tests (CLT-40, SRV-30): calls to count, and a counted stream to resume |
| [`hub_routing`](tests/hub_routing) | runtime | Tests of starting and finding the ww hub from client processes (CLT-39) |
| [`introspect_by_hash`](tests/introspect_by_hash) | runtime | Devices with introspection off (INT-22): hosts find the bundle by API hash in an embedded set, a crate's api_snapshots/bundles/ or the cache |
| [`introspect_compressed`](tests/introspect_compressed) | runtime | Compressed introspection data (INT-16): checks a server using introspect_compression = "lz4" against a plain one |
| [`introspect_compressed_api`](tests/introspect_compressed_api) | runtime | Test API for compressed introspection data (INT-16), used by tests/introspect_compressed |
| [`io_timebase`](tests/io_timebase) | runtime | ww_timebase end to end: a mock server through tests_common::start_device, the generated client through the real host event loop |
| [`io_timebase_api`](tests/io_timebase_api) | runtime | Test API root for ww_timebase: every trait of the crate at one level, used by tests/io_timebase |
| [`job_queue`](examples/job_queue) | runtime | A print queue served on the PC to many programs at once, on wire_weaver_server |
| [`job_queue_api`](examples/job_queue_api) | runtime | API of the job_queue example: a print queue on the PC that many programs use at once |
| [`keep_trying`](tests/keep_trying) | runtime | Keep-trying connections end to end (CLT-75): a generated client made with connect_keep_trying() against a generated server, and one following a server found over DNS-SD (CLT-82) |
| [`keep_trying_api`](tests/keep_trying_api) | runtime | API of the keep-trying connection tests (CLT-75): one observed property the device counts up |
| [`keyed`](tests/keyed) | runtime | Server of a keyed array (SRV-62): answers index_of, key[i], a multi read of all keys and the keys stream |
| [`keyed_api`](tests/keyed_api) | runtime | Keyed resource arrays (API-67): a packet dissector whose flows a client addresses by their key, not by index |
| [`large_messages`](tests/large_messages) | runtime | Tests of messages over the device's scratch buffers and over the link's limit (CLT-55) |
| [`large_messages_api`](tests/large_messages_api) | runtime | API of the large message tests (CLT-55): a result set as one reply, as a stream function and as pages |
| [`layers_lint`](tests/layers_lint) | runtime | Layer lint: every workspace crate has a layer in layers.toml, no crate takes one above its own layer unless layers.toml allow-lists the edge (TEST-36), no API crate reaches the runtime (API-68), and every crate has a [lints] table. |
| [`lean_server`](tests/lean_server) | runtime | SRV-60: a server built as a firmware is, ww_client_server without `multi` and `streams`, refusing those requests. |
| [`lifecycle`](tests/lifecycle) | runtime | Tests of the code generated for trait levels with a lifecycle and safe values (API-85) |
| [`lifecycle_api`](tests/lifecycle_api) | runtime | Test API of tests/lifecycle: levels a program must or may arm, with safe values and steps (API-85) |
| [`link_tour`](examples/link_tour) | runtime | The link layer and the framer by hand, with no device: packing, hellos, the UDP frame prefix |
| [`local_socket`](tests/local_socket) | runtime | A program served on a local socket and its generated client in another process, through one local trait (CLT-57) |
| [`local_socket_api`](tests/local_socket_api) | runtime | Test API of a program served on a local socket (CLT-57, TOOL-27), used by tests/local_socket and tests/python_module |
| [`media_box`](examples/media_box) | runtime | The media box example: a TV box server whose hub slot forwards to the hub's own process, the hub, and a client |
| [`media_box_api`](examples/media_box_api) | runtime | API of the media box example: a TV box whose hub and apps are mounted from other processes at run time |
| [`media_hub_api`](examples/media_hub_api) | runtime | API of the media box example's home hub: a lamp, served by its own process and mounted into the box |
| [`methods`](tests/methods) | runtime | Tests of methods_api's client-server dispatch: one test per method shape |
| [`methods_api`](tests/methods_api) | runtime | Test API of tests/methods: one method per dispatch shape, to test method dispatch end to end |
| [`minimal_shrink_wrap`](examples/minimal_shrink_wrap) | runtime | WireWeaver is a wire format and API code generator for resource constrained systems. |
| [`module_paths`](tests/module_paths) | runtime | Tests of types named by their module path through generated server and client code (API-46) |
| [`module_paths_api`](tests/module_paths_api) | runtime | API-46 test API: types in modules named by path, re-exports, renames, same-named types in different modules |
| [`motor_demo`](examples/motor_demo) | runtime | The motor controller demo: a field oriented controller on a simulated motor, its variables observed in three rate tiers |
| [`motor_demo_api`](examples/motor_demo_api) | runtime | API of the motor controller demo: about 50 variables in three rate tiers, observed while it runs |
| [`mount_backend_api`](tests/mount_backend_api) | runtime | The backend mounted in the mount forwarder tests (SRV-78): a hub with calls and a nested trait |
| [`mount_model_api`](tests/mount_model_api) | runtime | The template of a model a mount slot serves built at run time (SRV-92): a root of properties |
| [`mount_module`](tests/mount_module) | runtime | A mount slot served by a module in the device's own process (SRV-81): load, unload, reload, misbehaving modules, a model built at run time |
| [`mounts`](tests/mounts) | runtime | Server and client of mount slots (SRV-76): presence, requests under a slot, introspection below the root, names |
| [`mounts_api`](tests/mounts_api) | runtime | Mount slots (SRV-76): a TV whose hub and extensions are APIs of other processes, known only at run time |
| [`multi_req`](tests/multi_req) | runtime | Tests of multi requests (MultiCall, MultiRead, MultiWrite) and malformed ones against a real server |
| [`multi_req_api`](tests/multi_req_api) | runtime | API for multi requests (MultiCall, MultiRead, MultiWrite) and the malformed ones a server must survive |
| [`multi_root`](tests/multi_root) | runtime | Tests of two wire lines of one API in one crate (EVO-37): a server and client of each line |
| [`multi_root_api`](tests/multi_root_api) | runtime | API of two wire lines sharing a crate (EVO-37), with the sub-trait they share |
| [`observe`](tests/observe) | runtime | End-to-end tests of observed properties (SRV-18): Observe requests and PropertyUpdate events |
| [`observe_api`](tests/observe_api) | runtime | API of the observed properties tests (SRV-18): get_set and value_on_changed, sized and unsized |
| [`observe_arrays`](tests/observe_arrays) | runtime | End-to-end tests of observed properties under resource arrays (API-63) |
| [`observe_arrays_api`](tests/observe_arrays_api) | runtime | API of the resource-array observe tests (API-63): browser slots, players that come and go, Playback |
| [`observe_batched`](tests/observe_batched) | runtime | End-to-end tests of batched observe (API-39): Samples mode, Batched::One, and a shared sample_times column |
| [`observe_batched_api`](tests/observe_batched_api) | runtime | API of the batched observe tests (API-39): +observe+batched properties next to a plain one |
| [`observe_gained`](tests/observe_gained) | runtime | End-to-end tests of a property that gains +observe on its wire line (EVO-118): old and new clients and devices |
| [`observe_gained_api`](tests/observe_gained_api) | runtime | API of the tests of a property that gains +observe on its wire line (EVO-118), at three revisions of it |
| [`own_snapshot`](tests/own_snapshot) | runtime | Tests own_snapshot! (EVO-86): a crate's embedded snapshot equals what ww_snapshots encodes from its saved file. |
| [`own_snapshot_api`](tests/own_snapshot_api) | runtime | Plain wire types on w0, with no API root, that embed their own saved snapshot (EVO-86). |
| [`own_tests_api`](tests/own_tests_api) | runtime | An API whose own integration test generates its bundle with ww_codegen!, naming the package's library. |
| [`pins_dep`](tests/pins_dep) | runtime | Stand-in dependency for wire_weaver_evolution's own pins::refresh tests (EVO-70) |
| [`power_stage_api`](examples/power_stage_api) | runtime | A power converter's values observed at its switching rate, for the high-rate observe benches |
| [`properties`](tests/properties) | runtime | Tests of properties_api's get/set dispatch and multi-request indices (CLT-15) against an array of channels |
| [`properties_api`](tests/properties_api) | runtime | Test API of tests/properties: read-write properties plain, fallible, user-defined and in an array |
| [`python_arming_api`](tests/python_module/arming_api) | runtime | Test API root for arming_pytest_device (SRV-122): levels with times that no test waits for |
| [`python_module`](tests/python_module) | runtime | Tests of the Python module (TOOL-27, TOOL-46, TOOL-47, TOOL-49): wire_weaver_py as an extension module, built by maturin. |
| [`python_native`](tests/python_native) | runtime | An extension module of its own over a generated client, holding the classes of wire_weaver_py (TOOL-48), built by maturin. |
| [`quantities`](tests/quantities) | runtime | ww_si quantities through the dynamic client (CLT-31): values read and shown with their units |
| [`quantities_api`](tests/quantities_api) | runtime | API exercising ww_si quantities as dynamic clients see them (CLT-31): named units, Series, Fixed, AnyQuantity |
| [`reconnect_design_api`](tests/reconnect_design_api) | runtime | Two designs on w0 of one device API whose methods swapped their ids (CLT-81): a device comes back with the other one |
| [`reconnect_revision`](tests/reconnect_revision) | runtime | Reconnects onto another revision of the device's API end to end (CLT-81): keep-trying, reconnect() and reconnect_as() |
| [`reconnect_revision_added_api`](tests/reconnect_revision_added_api) | runtime | Revision w1.1 of reconnect_revision_api that adds a method (CLT-81): a device of it is compatible with clients of w1.0 |
| [`reconnect_revision_api`](tests/reconnect_revision_api) | runtime | API of the reconnect-onto-a-new-revision tests (CLT-81): an observed property, two counted streams and a method |
| [`reconnect_revision_changed_api`](tests/reconnect_revision_changed_api) | runtime | Revision w1.1 of reconnect_revision_api that changes the item type of one stream (CLT-81): that stream is incompatible |
| [`recursive`](tests/recursive) | runtime | Tests of self-referential user types in an API (RefBox, RefVec of the type itself) |
| [`recursive_api`](tests/recursive_api) | runtime | API with self-referential user types: an expression tree through RefBox and a tree through RefVec |
| [`redundant_can`](tests/redundant_can) | runtime | Tests redundant CAN (TR-49): nodes on two and three simulated buses that break, stall and come back |
| [`run_time_registry`](tests/run_time_registry) | runtime | Tests of ww_registry: an API built at start, served as the whole device and in a mount slot |
| [`sensor_packet`](examples/sensor_packet) | runtime | A sensor node's radio packet on the wire with shrink_wrap alone: no API, no framework |
| [`series`](tests/series) | runtime | Tests of Series<T> (SW-60) in every position of an API, through generated server and client code |
| [`series_api`](tests/series_api) | runtime | Series<T> (SW-60) of numbers in every position of an API: arguments, returns, fields, properties, streams |
| [`serve_trait`](tests/serve_trait) | runtime | Tests of a server generated with serve_trait (SRV-49): requests forwarded to the local trait |
| [`serve_trait_api`](tests/serve_trait_api) | runtime | Test API of a server generated with serve_trait (SRV-49), exercised by tests/serve_trait |
| [`serve_trait_feed_api`](tests/serve_trait_feed_api) | runtime | Test API of counted and reliable streams in a local trait (CLT-77), used by tests/serve_trait |
| [`serve_trait_gauge_api`](tests/serve_trait_gauge_api) | runtime | Test API of a level defined in a crate of its own, with its local trait (CLT-58), used by tests/serve_trait |
| [`serve_trait_levels_api`](tests/serve_trait_levels_api) | runtime | Test API of a server generated with serve_trait for nested levels and resource arrays (CLT-58), exercised by tests/serve_trait |
| [`settings`](examples/settings) | runtime | Two settings kept across a reboot by ww_settings on a simulated flash |
| [`settings_api`](examples/settings_api) | runtime | API of the settings example: two settings kept across a reboot, and the groups the device keeps |
| [`settings_evolution`](tests/settings_evolution) | runtime | Tests the evolution checker on later versions of a settings group, one per rule of stored settings (EVO-87). |
| [`settings_evolution_api`](tests/settings_evolution_api) | runtime | A settings group as released, the base the evolution checker compares later versions with (EVO-87). |
| [`shared_bench`](examples/shared_bench) | runtime | Programs sharing the shared bench example device through the ww hub (a bit rate sweep, a viewer), and the device simulated on a PC on a local socket |
| [`shared_bench_api`](examples/shared_bench_api) | runtime | API of the shared bench example device: a test fixture with two claimable CAN buses and a supply voltage stream, shared through the ww hub |
| [`shared_bench_py`](examples/shared_bench_py) | runtime | wire_weaver_py as an extension module, built by maturin, for the shared bench example's Python monitor (A10). |
| [`shared_handlers`](tests/shared_handlers) | runtime | Tests of SRV-65 (shared handlers): the &self dispatch tree, is_shared and the receivers ww api scaffold writes. |
| [`shared_handlers_api`](tests/shared_handlers_api) | runtime | Test API of SRV-65 (shared handlers): shared and exclusive items in levels, arrays, a keyed array and a global trait. |
| [`shared_sub_level`](tests/shared_sub_level) | runtime | Tests of one sub-level client shared by two wire lines (CLT-68) |
| [`shared_sub_level_api`](tests/shared_sub_level_api) | runtime | Two wire lines of one API (EVO-37) reaching the same sub-traits at different places, for tests/shared_sub_level (CLT-68). |
| [`short_name`](tests/short_name) | runtime | Tests a device's short product name (API-81) in its API id string and its introspection data |
| [`short_name_api`](tests/short_name_api) | runtime | A device's short product name (API-81), declared by its API root |
| [`skipped_dep_api`](tests/skipped_dep_api) | runtime | Test traits whose definitions an API using them leaves out against this crate's snapshot: used by wire_weaver_core's snapshot and definition cache tests instead of ww_uart and ww_gpio (R7). |
| [`skipped_root_api`](tests/skipped_root_api) | runtime | Test API root made only of skipped_dep_api's traits: used by wire_weaver_core's snapshot and definition cache tests instead of uart_api and all_gpio_api (R7). |
| [`snapshot_set`](tests/snapshot_set) | runtime | Tests snapshot_set! (EVO-90): the set embedded in rustc holds the snapshots of every crate the workspace's lock lists. |
| [`source_bundle_api`](tests/source_bundle_api) | runtime | Plain wire types that embed their bundle made from the source, other crates' definitions in-line (EVO-89). |
| [`source_bundle_mount_api`](tests/source_bundle_mount_api) | runtime | An API with a mount slot that embeds its bundle made from the source (EVO-93). |
| [`source_wire_api`](tests/source_wire_api) | runtime | Plain wire types on a stable wire line whose source_bundle! states it as SOURCE_WIRE (EVO-91). |
| [`staged`](tests/staged) | runtime | Tests of staged properties and commits (API-66) over the simulated link |
| [`staged_api`](tests/staged_api) | runtime | Test API of tests/staged: staged properties plain, bounded, fallible, in arrays and behind a cfg (API-66) |
| [`standalone`](tests/standalone) | runtime | Host-side tests of standalone_api's types through a generated client, where the dependency isn't a wire_weaver API crate (API-60). |
| [`standalone_api`](tests/standalone_api) | runtime | Test API using standalone_units' types, a dependency that isn't a wire_weaver API crate (API-60); used by tests/standalone. |
| [`standalone_units`](tests/standalone_units) | runtime | A crate not built on wire_weaver (API-60): plain data types with shrink_wrap only as an optional dependency, used by tests/standalone_api. |
| [`stdlib_evolution`](tests/stdlib_evolution) | runtime | Checks ww_link, ww_client_server, ww_arming, ww_chorus, ww_timebase, ww_tap, ww_trace_context and the ww_base crates (from the checkout Cargo.lock pins) against its api_snapshots/ (TOOL-31, EVO-71): one test per crate, kept out of each crate's own Cargo.toml so a narrow feature-set test of theirs (ww_si, ww_numeric) never unifies with wire_weaver_evolution's own wide feature needs. |
| [`story_05_two_cables`](stories/05_two_cables) | runtime | Story 05: a burn-wire command that arrives although one of two CAN cables breaks in the middle of it |
| [`story_05_two_cables_api`](stories/05_two_cables/api) | runtime | API of story 05: the burn wires of the rover's avionics |
| [`streams`](tests/streams) | runtime | Tests of streams_api's basic stream and sink dispatch: plain streams and sinks, user-defined item types, an array of streams, and sideband values. |
| [`streams_api`](tests/streams_api) | runtime | Test API of tests/streams: plain streams and sinks, user-defined item types, an array of streams, and sideband values. |
| [`streams_batched`](tests/streams_batched) | runtime | Batched streams end to end (API-41): plain, counted and reliable streams collected and sent as one Series per event. |
| [`streams_batched_api`](tests/streams_batched_api) | runtime | API of the batched stream tests (API-41): plain, counted and reliable streams sent in batches, one Series per event. |
| [`streams_borrowed_error`](tests/streams_borrowed_error) | runtime | Stream functions whose error type borrows (API-35): plain and counted streams that refuse a second open with a server-borrowed error. |
| [`streams_borrowed_error_api`](tests/streams_borrowed_error_api) | runtime | API of the borrowed stream error tests (API-35): stream functions whose handler returns an error borrowed from the server. |
| [`streams_reliable`](tests/streams_reliable) | runtime | Counted and reliable streams end to end (API-30, API-31): positions, device losses, the store, status reads, close and resume with backfill. |
| [`streams_reliable_api`](tests/streams_reliable_api) | runtime | API of the counted and reliable stream tests (API-30, API-31): stream functions with arguments and a result. |
| [`tests_common`](tests/tests_common) | runtime | Shared test support: runs a generated server on ww_device::Server in a device thread against the host event loop, for every tests/* integration test. |
| [`thermo`](tests/thermo) | runtime | A host driver for every wire line of thermo_api (EVO-28, EVO-42): one generated client per line behind one facade. |
| [`thermo_api`](tests/thermo_api) | runtime | The API of the multi-line bench (EVO-28, EVO-42): a small temperature logger with every wire line still in use. |
| [`thermo_devices`](tests/thermo_devices) | runtime | Simulated firmware of every line of the thermo_api bench (EVO-28), on tests_common's in-process link. |
| [`thermometer`](examples/thermometer) | runtime | Client of the thermometer example device, and the device simulated on a PC over WebSocket |
| [`thermometer_api`](examples/thermometer_api) | runtime | API of the thermometer example device: temperatures with units, a property, an observed value, a stream |
| [`thermometer_device`](examples/thermometer_device) | runtime | The thermometer example device: one server for the simulated device on a PC and the firmware of every board |
| [`thermometer_py`](examples/thermometer_py) | runtime | Python scripts of the thermometer example, with wire_weaver_py of this checkout as the `wire_weaver` module |
| [`toml_settings_api`](tests/toml_settings_api) | runtime | Test API of ww_json's TOML form (INT-18): a settings tree of nested structs, quantities, enums, lists and options |
| [`totals`](tests/totals) | runtime | Tests of running totals over plain sinks (API-70): a lossy UDP link that drops and reorders datagrams, WebSocket, a second sender. |
| [`totals_api`](tests/totals_api) | runtime | Test API of tests/totals: running totals over plain sinks, of a struct of Fixed values and of a counted unit. |
| [`track`](tests/track) | runtime | Tests of #[track] (API-71): the layout of each stream in a device's introspection data |
| [`track_api`](tests/track_api) | runtime | API of the #[track] tests (API-71, API-74): streams laid out as points, spans, series and states, with dims and flags |
| [`traits`](tests/traits) | runtime | Tests of traits_api's trait composition and addressing: sub-traits nested, in arrays and shared/claimable through the hub. |
| [`traits_api`](tests/traits_api) | runtime | Test API of tests/traits: sub-traits nested, in arrays and shared/claimable through the hub (SRV-34). |
| [`tx_waits`](tests/tx_waits) | runtime | Tests of the waits of a CAN node's frames (TR-50): read over its API, and measured on a busy simulated bus |
| [`tx_waits_api`](tests/tx_waits_api) | runtime | Test API of tests/tx_waits: a CAN node that shows how long its frames wait (TR-50) |
| [`wasm_module_api`](examples/wasm_module_api) | runtime | API of the wasm module example: a calculator a firmware serves from a wasm module in a mount slot |
| [`wasm_module_api_evolved`](examples/wasm_module_api_evolved) | runtime | The wasm module example API in a later version: what a reloaded module serves |
| [`wasm_slot`](examples/wasm_slot) | runtime | Client of the wasm slot example firmware on B135B: modules in mount slots, run by wasefire-interpreter and wasmi |
| [`wasm_slot_api`](examples/wasm_slot_api) | runtime | API of the wasm slot example firmware: mount slots served by wasm interpreters, loaded from images in flash |
| [`wire_line`](tests/wire_line) | runtime | Link setup decides on the wire line, not the crate version (EVO-25): old firmware on an old line connecting to a host built against a newer one. |
| [`wire_line_api`](tests/wire_line_api) | runtime | An API after a crate breaking bump that stayed on its wire line (EVO-25); used by tests/wire_line against wire_line_old_api firmware. |
| [`wire_line_fixture_api`](tests/wire_line_fixture_api) | runtime | Test trait of EVO-26 (a sub-trait's #[since] names its own crate's wire line): used by wire_weaver_client's compat/global_paths tests instead of a path dependency on ww_stdlib/ww_board_info. |
| [`wire_line_old_api`](tests/wire_line_old_api) | runtime | The API of tests/wire_line at its old version, wire w2.3, as firmware already in the field runs it. |
<!-- /spirit-level:crates -->
