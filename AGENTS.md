# AGENTS.md

Guidance for AI code assistants working in this repository.

## What this is

WireWeaver is a set of Rust crates for designing `#[no_std]` device APIs (methods, streams, properties) with its own
wire format, `shrink_wrap`: zero-copy, no-alloc, bit/nibble-packed, backwards and forwards compatible. One trait
definition generates the server (firmware) and client (host) code, `no_std` and `std`, sync/async/blocking/promise.
The dense wire format is useful on `std` too (many small objects without compression).

Read `docs/index.md` first, then `docs/serdes/shrink_wrap.md` and `wire_format.md`, `docs/serdes/derive.md` with
`derive_reference.md`, `size_assumptions.md` and `layouts.md` (read before touching any type definition),
`docs/serdes/showcase.md` (byte-verified tricks), `docs/api/overview.md`, `docs/advanced/generic_types.md`, and
`docs/basic/changing_your_api.md`, `docs/evolution/versions.md`, `rules.md`, `rules_api.md` and `rules_settings.md`. The SerDes pages but the conformance ones live in the
shrink_wrap repository, the pages of `ww_si`, `ww_numeric`, `ww_version`, `ww_error`, `ww_date_time`, `ww_usb_id` and the units in
the ww_base repository, the standard library's API pages in the ww_stdlib repository: `just book-assemble` copies
them into `docs/serdes/` and `docs/std_library/` (git-ignored) from the checkouts `Cargo.lock` pins, and
ww_stdlib's from its `main` branch (`book_sources.toml`, `ww_book`). Tapes and logring have books of their own in
their repositories, linked by URL from `docs/tapes.md` and `docs/logring.md`, never included. Prefer the docs (`docs/`, built with zensical) to the source; where they are unclear, the source and its
comments are authoritative.

## Numbers are typed: never a bare integer or float

Almost every number in an API type (property, method argument or return, stream item, field of a
`#[derive_shrink_wrap]` type) is typed, not a bare `u32`/`u64`/`f32` with its meaning in the name (`timeout_ms`,
`item_count`, `scale_id`) or in a comment (`/// percent`): a physical quantity is an `exact_units` / `ww_si` type, a
count is a counted unit, an identifier is a newtype, a position or sequence number is `Index`/`IndexFrom1`/`Seq`.
`Fixed` and a single-field newtype with the `transparent` directive (DER-18) are exactly their `T` on the wire, so
this costs no byte and no cycle (DER-20), and clients, `ww`, Python and the evolution checker then know what the number means. A bare integer or float stays
only with a reason: a raw protocol field (a register, a wire-format byte) or a truly dimensionless scale. A
single-field newtype without `transparent` is evolvable and stores an extra length byte in its parent: a silent wire
break when it replaces its `T`. Some existing newtypes lack it, so check a new one with `to_ww_bytes()` against its `T`.

| What                              | Type                                                                         |
|-----------------------------------|------------------------------------------------------------------------------|
| durations, timeouts, periods      | `Millis<u16>`, `Micros<u32>`, `Nanos<T>`, `Fixed<Second, One, u32>`          |
| sizes                             | `Bytes<u32>`, `Fixed<Byte, Kibi, u16>`, `Fixed<Bit, One, T>`                 |
| ratios, percent, ppm              | `Fixed<Ratio, Centi, u8, Range<0, 100>>`, `Ppb<i32>`, `Duty16`, `Q15`        |
| any physical value                | `Fixed<Volt, Milli, i16>`, `Fixed<Hertz, Kilo, u32>`, ADC codes as `FullScale` |
| temperatures, headings           | `Point<Celsius, Fixed<Kelvin, Centi, i16>>`, `Point<Angle<Degree>, ..>`     |
| counts                            | `Fixed<Item, One, u32>` (a counted unit; declare your own with `unit!`)      |
| identifiers                       | a newtype: `pub struct ScaleId(u8);` (`#[derive_shrink_wrap]`)              |
| positions in a table, channels    | `Index<Sample, u32>`, `IndexFrom1<Item, u8, Range<1, 4>>`                   |
| sequence numbers                  | `Seq<Frame, u16>` (wraps, RFC 1982 compare)                                  |
| device timestamps                 | `ww_si::Timed<T>`, `Second` from the `ww_timebase` clock                     |
| unit chosen per device at run time | `ww_si::Quantity<U>` (prefix and number type on the wire), `AnyQuantity`    |

- **Pick `T`** as the smallest storage that holds the largest value at the chosen step: integers by default
  (`u16` ms up to 65 s, `u32` µs up to 71 min, `u64` µs for timestamps), signed only when the value can be negative,
  `f32`/`f64` only for values without a fixed resolution. The step (`P`: `Milli`, `Centi`, `Kibi`, `Pow10<E>`,
  `Rational<N, D>`, `FullScale<V, BITS>`) is the device's real resolution.
- **Bounds** (`B`, default `Unbounded`): `Range<MIN, MAX>` (inclusive, `RangeU64`, `RangeDec` for floats) whenever
  the device can't take every value of `T`. They are checked on decode, so an out-of-range `set` is refused before
  the handler runs and clients refuse it before sending.
- **Counted things** (`Sample`, `Frame`, `Packet`, `Item`, ...) are units. An API declares its own unit with
  `unit!`, step with `scale!` and a register formula's zero with `origin!` (`tests/quantities_api/src/lib.rs`).
- **Wall-clock time**: a Unix timestamp is a point, `ww_si::origins::UnixMicros<u64>` (`UnixSecs`, `UnixMillis`,
  `UnixNanos`; origin `UnixEpoch`), a device's own clock `DeviceMicros<u32>` (`DeviceBoot`).
- **Not yet**: GPS, TAI and leap-second-aware instants (exact_units PT-3 instants-named-epochs) don't exist, so such
  a timestamp is a Unix point with the time scale in its doc comment; the C consumer reads a `Fixed` as its
  `T` but has gaps for `Point`/`Index`/`Seq` (API-26); `serde` forms are exact_units IO-5. Sentinel codes next to
  `Bounds` landed in exact_units (`NUM-8`): `Option<Fixed<..>>` is no longer the only way to mark a niche value.
- `ww api check` and `ww api scaffold` print a hint for a plain integer whose name ends in a unit suffix (TOOL-22);
  silencing it with `#[no_unit_hint]` needs a reason (a register value, a raw protocol field).

```rust
// Before: the unit lives in names and comments, nothing checks it
pub struct Status { pub uptime_s: u32, /** percent */ pub battery: u8, /** °C x100 */ pub temp: i16,
                    pub frame_seq: u16, pub timeout_ms: u16 }
// After: the same bytes, the unit and bounds in the type
use ww_si::{Fixed, Millis, Point, Range, Seq, origins::Celsius, prefix::{Centi, One},
            units::{Frame, Kelvin, Ratio, Second}};
pub struct Status {
    pub uptime: Fixed<Second, One, u32>,
    pub battery: Fixed<Ratio, Centi, u8, Range<0, 100>>,
    pub temp: Point<Celsius, Fixed<Kelvin, Centi, i16>>,
    pub frame: Seq<Frame, u16>,
    pub timeout: Millis<u16>,
}
```

A count: `item_count: u32` becomes `items: Fixed<Item, One, u32>`. An id: `scale_id: u8` becomes `scale: ScaleId`
(`#[derive_shrink_wrap] pub struct ScaleId(u8);` defined once, reused everywhere that id crosses the wire).

Docs: `exact_units` itself (`Fixed`, scales, bounds, aliases, points, indices, rounding, customary units) has its
own book at [exact.vhrd.tech](https://exact.vhrd.tech/); `docs/std_library/exact_units.md`, `ww_si.md`, `points.md`,
`indices.md`, `rounding.md`, `customary.md` and `units_in_the_model.md` cover only the WireWeaver side (the API
model, `ww`, Python, the dynamic client, the wire bytes). `exact_units` lives in its own repository
(romixlab/exact_units), taken by git with no pin in `Cargo.toml`: `Cargo.lock` records the resolved commit, so a
break on its side shows up fast, and `cargo update -p exact_units` moves it forward (a git dependency's new commit
must land on its remote's default branch before `Cargo.lock` can name it). `ww_si` re-exports all of it, so an API
writes `ww_si::..` and turns on the unit groups it needs as `ww_si` features (`time`, `electrical`, `counting`, ...).
`shrink_wrap` and `shrink_wrap_derive` come the same way from their own repository (romixlab/shrink_wrap), with its
size bench and fuzz targets; `cargo update -p shrink_wrap` moves them. The base crates (`ww_si`, `ww_numeric`,
`ww_version`, `ww_global`, `ww_error`, `ww_date_time`, `ww_keyed`, `ww_usb_id`, `ww_crc`) come from vhrdtech/ww_base, with their
tests, feature-set checks and `api_snapshots/`; `cargo update -p ww_si` moves them, and `tests/stdlib_evolution`
checks their snapshots in the checkout `Cargo.lock` pins. The standard library's crates (`ww_gpio`, `ww_dfu`, ...,
`ww_bus_slave`, `ww_std_cli`) live in vhrdtech/ww_stdlib, which builds on this repository; nothing here depends on
them. To change both together, put a `[patch]` to a
checkout in the worktree's `.cargo/config.toml` (never committed); the crate walker reads it too.

## FEATURES.md

`FEATURES.md` is the feature tracker and roadmap, the only place status is kept (no README checklists, TODO files or
external trackers). Check it before starting a feature and update the matching item in the same change when finishing
one (conventions at its top). The book only links the five repositories' trackers on GitHub
(`docs/reference/feature_trackers.md`); no tracker is copied into it.

- IDs are stable per area (`SW-3`, `SRV-4`, `CLT-12`): never renumber or reuse one, new items take the next free
  number of their area. Use them in commit messages, CHANGELOG entries and `// TODO(SRV-4): ...`.
- When talking to the user, name an ID with a 2-4 word kebab-case slug from its title: `CLT-12
  stream-receive-timeout`, never bare. Commits, CHANGELOG and TODOs keep the bare ID.

## Commands

```sh
just check            # cargo check: root workspace (+ ww_device feature sets), mcu/, every examples_mcu/ board
just test --changed   # nextest of the crates changed against main and their dependents; before a session's work is ready
just test             # everything (test-all: nextest, feature-set runs, C and docs checks); the landing gate runs it
just lint             # what CI checks besides tests: fmt, cargo sort -w -g, typos, clippy and rustdoc -D warnings, C
just build-docs       # build the docs site and check its links
just save-snapshots   # API snapshots of ww_tap, ww_link, ww_timebase, ww_client_server, ww_arming and test fixtures into api_snapshots/
just conformance-update   # fill in golden bytes of new conformance cases
just jobs=4 test --changed   # caps CARGO_BUILD_JOBS / NEXTEST_TEST_THREADS at 4 for that run (also test-all, lint, check); unset leaves them inherited
```

`just --list` has the rest (fuzzing, QEMU, hardware, Python). Single test: `cargo nextest run -p <crate> <test>`
(nextest is required). To see what a `ww_codegen!`/`ww_impl!` call generates, add `debug_to_file =
"../../target/some_name.rs"` to it and read that file; don't reason about macro output blind.

CI (`.github/workflows/ci.yml`) fails on any warning, cargo's own included, on the toolchain `rust-toolchain.toml` pins
for local builds too; run `just lint` and the matching tests before calling a change done. Plain `cargo sort` flattens
the grouped `[workspace.dependencies]`, always pass `-g`; project words go into `typos.toml`. Tests run with default
features only (`defmt` breaks host linking). Crates under `examples/` and `tests/` are `publish = false`. `mcu/`,
`examples_mcu/*` and `wire_weaver_tool` are separate workspaces (embedded targets, egui): build them from their
directory or through `just`.

A piece that only edits doc comments, crate docs or `description` lines still changes API snapshots (they compare doc
comments) and fixtures that tests copy. Run `cargo nextest run -p stdlib_evolution -p blinky_api -p wire_weaver_cli`
for it, and `just save-snapshots` when a snapshot differs.

### Test time limits

`.config/nextest.toml`'s timeouts are hang detectors, not speed checks: SLOW after 15 s, killed after 30 s, so a
loaded PC can't fail the gate. Don't lower them per test or raise them; a test that only passes with more time hangs
or waits on the wall clock, which is the bug to find. Speed is looked at by itself: a test that takes over a second
alone is worth a look. Tests don't assert wall-clock rates (`tests/observe` drives the device with a fake clock), and
an outcome never depends on real time (tokio's paused clock, the simulated USB and UDP of `in_process`). Check timing
changes with `cargo nextest run --stress-count N` under CPU load.

### Conformance matrix

The wire format has several implementations on purpose (the derive's layout, and the `ww_self`-based dynamic client,
Python and C), kept byte-identical by one corpus, `tests/conformance/corpus.json` (TEST-23,
`docs/serdes/conformance.md`). A new or changed wire feature lands only with its cases in the corpus, green across
the consumers; a consumer that can't express a case gets a gap mark naming a `FEATURES.md` item, never a silent
skip. New case: `"bytes": "?"` plus the Rust value in `tests/conformance/src/derive.rs`, then `just
conformance-update`. Golden bytes don't change once in: `frozen_bytes` (TEST-24) fails when a case sealed at the merge
base (or `CONFORMANCE_BASE`) changed or disappeared; the only escape is a new `"wire_change": "EVO-n / reason"` on
the case with that `EVO-n` item and a breaking CHANGELOG entry. Until our internal device/host tracking lists the
format as in use anywhere, such a change needs no other reason than a better design. `coverage` (TEST-25) fails when a wire-relevant
`ww_self::Type` variant or derive directive has no case and no gap in `tests/conformance/src/coverage.rs`.

## Proper fixes, never a lost capability

- A bug or limit found on the way (codegen, wire format, a test) is fixed where it lives, as its own commit or piece.
  Never sidestep it with renames, special cases or workarounds in the code that found it.
- A removal, replacement or refactor keeps everything that worked before: build the replacement first. Never narrow
  tests, docs or `FEATURES.md` to fit a loss; scope limits what a change adds, not what it may break.
- When such a prerequisite is too big for the change, stop and say so with an estimate and a plan, before taking a
  shortcut.
- Flaky and slow tests: find the cause, never raise a limit.

## Firmware: stack, cycles and flash

The device side runs on small MCUs, often in interrupts: every change to server codegen, `ww_stream`, `shrink_wrap`'s
writers or the standard library's types firmware uses is checked for stack, cycles and flash, not only correctness.

- **Stack.** Big state (stores, outboxes, `ObserveState`, buffers) lives in a `static`, set up in place: a
  `const fn new` or an `init` into `&'static mut MaybeUninit<_>` (`ObserveState::init`). Never build it by value and
  move it (that once cost a 31-35 KB frame). Check frames (`-Z emit-stack-sizes`, `cargo call-stack`, or QEMU's M3
  with 64 KB RAM); keep the hot path small (an observe cells row is ~50 B).
- **Optimization level.** Measure at the profile firmware ships with and say which: `opt-level = "z"` was 2.4x
  slower than `3` on the Series writers. Generic code is instantiated in the firmware crate, so a per-package
  `opt-level` doesn't help; small hot per-item functions get `#[inline(always)]`.
- **Measure, don't guess.** Instruction counts with `examples_mcu/qemu_icount` (bounded `--max-insns`, `--timeout`,
  trace from QEMU's stderr), cycles with DWT `CYCCNT` on real silicon (the STM32H725 on one of our dev PCs), `just
  units-budget` / `units-elf` for unit types. Instructions are not cycles: report both as what they are, with the
  clock. Benchmark bins exit QEMU on a HardFault.
- **Flash.** A choice fixed at build time is a type or const parameter, so the linker drops what isn't used
  (`DeltaPacked` as a type: 15 KB instead of 91 KB). Shared crates don't turn on wide types or optional features for
  everyone (a `u64` in `ww_client_server` once cost every firmware 7.7 KB); hosts get them through `std` / `host`.
- **Data layout.** Per-item generic walks are slow on MCUs: loops over struct-of-arrays columns were 2-4x faster with
  the same bytes. Interrupt-side capture is a few stores and a counter (observe cells), encoding in task context.

## Native code

Dependencies are pure Rust; spl's `no-sys-crates` allow list in `spirit_level.toml` names the exceptions, for these
reasons:

- `cc`: `shrink_wrap_c` builds the C runtime of the wire format to check it against the Rust crate; `ring` compiles
  its C and assembly with it.
- `ring`: rustls' crypto provider for the snapshot fetch (`ureq`); no audited pure-Rust provider exists yet.
  `ww_snapshots` names it itself, because `ureq`'s `rustls` feature brings `aws-lc-sys` (C, built with cmake). Only
  `wire_weaver_client`'s `snapshot_fetch` links it: `ww_hub` and a default client build no C (`tests/layers_lint`).
- `pyo3`, `pyo3-ffi`: the Python bindings link libpython.
- `io-kit-sys`: `nusb` on macOS, where IOKit is the system's USB API (a system framework, nothing bundled).
- `wasm-bindgen-shared`: `nusb`'s WebUSB backend on `wasm32` only; its `links` key marks the version, it links nothing.

## Workspace layout

The crates live in `crates/`, grouped by role: `model` (the API description, codegen, snapshots, the evolution
checker), `protocol` (what both sides of a link share, the runtime crate `wire_weaver` included), `device` (firmware
side, with the C runtime), `host` (client, server and hub on a PC, simulated buses) and `tools` (command lines, Python, the viewer,
benchmarks). A crate depends only on its own group and those named before it. One folder is one crate,
`crates/GROUP/CRATE`: put a new one into the group of its role (it is a workspace member by that) and list it in
`layers.toml` with the group as its `layer`; spirit_level and `tests/layers_lint` check both. The layer `runtime` there is
everything outside `crates/` (tests, examples, `mcu/`); any crate may use those as dev dependencies.

The codegen pipeline (read `wire_weaver_derive`, then `wire_weaver_core`):

- **`crates/device/shrink_wrap_c/`**: the C runtime of the wire format (`docs/c.md`), checked against the Rust crate.
  The wire format itself (`shrink_wrap`, `shrink_wrap_derive`) is its own repository, taken by git.
- **`crates/model/wire_weaver_derive/`**: `ww_trait`/`ww_api_root` (walk the trait and emit a Rust trait for rustdoc
  with `ww_api::api_doc` markers plus the `*_FULL_GID`/`*_COMPACT_GID`/`*_WIRE_VERSION` consts),
  `ww_codegen!`/`ww_impl!` (re-parse the marked trait's source and emit server/client code),
  `full_version!`/`compact_version!`.
- **`crates/model/ww_api/`**: what an API crate depends on, free of the runtime: the prelude (derive macros,
  `shrink_wrap`, `ww_error`, `ww_version`) and `api_doc`. `tests/layers_lint` fails an API crate whose normal
  dependencies reach `wire_weaver` (`layers.toml` `[api] crates`).
- **`crates/model/wire_weaver_core/`**: `transform/` turns the source into an AST (`api.rs`, `ty.rs`, `crate_walker.rs`
  walks and re-parses dependency crates, `unit_hint.rs`), `codegen/` emits server (`codegen/server`, with the scaffold),
  client (`codegen/client`) and type code (`ty_def.rs`). `pattern_model` parses the `"pattern=keyword"` strings of every
  `*_model` argument. `gen_client`/`gen_server` serve `build.rs` use.
- **`crates/protocol/wire_weaver/`**: the runtime crate of servers and clients: re-exports `ww_api` (its prelude
  includes `ww_api::prelude`), `WireWeaverAsyncApiBackend`/`WireWeaverApiBackend` (sans-IO server traits), the handler
  `Context` (seq, medium, `EventOut`/`BlockingEventOut`), `RpcResult`/ `GetResult`/`SetResult`. Generated server code is
  IO-free; transport is separate.
- **`crates/host/wire_weaver_client/`**: the `std` client runtime (event loop, `Commander`, the dynamic client); host
  transports (USB, RTT, WebSocket, UDP, local socket, in-process, hub) are `Transport` impls behind features
  (`event_loop/transport.rs`). Firmware has a client of its own, `client = "embedded"` on `ww_device::client` (CLT-14),
  blocking and async; `client = "requests"` generates only the request description every client is built on, for
  firmware (CLT-117).
- **`crates/model/ww_quantity/`**: `ww_si` quantities known only from introspection data (`DynUnit`, `DynQuantity`, text
  input), for the dynamic client, `ww`, Python and `ww_json`; free of the client runtime (`tests/layers_lint`).
- **`crates/protocol/ww_client_core/`**: the client's side of a link and its requests, sans-IO and `no_std`:
  `wire_weaver_client`'s event loop runs on it, and firmware's client, `ww_device::client` (CLT-14, CLT-118).
- **Transport and device**: `ww_link` (link layer), `ww_framer` (packs small messages into packets and splits big
  ones), `ww_device` (sans-IO `DeviceLink`, async `Server` with `wait()`/`handle()`, `blocking::Server`; RTT,
  WebSocket, UDP and `embassy-net` behind features), `mcu/wire_weaver_usb_embassy` (embassy-usb class).
- **APIs built at start** (SRV-123): `ww_registry` (cells and functions, no macro, no heap), `ww_sketch` (prototypes),
  `ww_registry_c` with `arduino/WireWeaver`; their tests are in `tests/run_time_registry`.
- **Device-side crates**: `ww_stream` (streams, observe), `ww_settings`, `mcu/ww_ecc_flash` (`EccSafeFlash`,
  `docs/advanced/ecc_flash.md`), `ww_lz4`.
- **Host tools**: `wire_weaver_cli` (library: the generic `ww` commands and the registry each command registers
  with, `registry::CommandDef`), `cargo ww` (the example `ww_generic`: generic commands only), `ww_hub`/`ww_hub_api` (the per-user hub),
  `ww_clock_sync`, `ww_clock_fit` (the clock estimator, also of a node on a bus), `ww_tap`,
  `wire_weaver_py` (Python, a library) with its wheel `wire_weaver_wheel` (vhrdtech/ww_tools),
  `wire_weaver_evolution` (the compatibility checker), `wire_weaver_tool` (egui viewer, `docs/dev_tool.md`).
  Layer 7, the `ww` binary (plugins `ww NAME` run `ww-NAME` from PATH) and the Python wheel, is vhrdtech/ww_tools: it
  links ww_stdlib's (`ww_std_cli`), logring's and chunky_mcu_updater's commands and takes this repository by git, so
  nothing here depends on it; its recipes install `ww`, the root's use the example `ww_generic`.
  Nothing here depends on another repository by path; `exact_units` and the ww_base crates come by git, with
  the commit tracked in `Cargo.lock`, never pinned in `Cargo.toml`. Nothing here depends on `ww_tape`: the tap's
  decoder, `ww_tape_bundle` and the tape identity tests are in vhrdtech/ww_tools.
- **The standard library** (vhrdtech/ww_stdlib, layer 6, its own repository): reusable API traits and types for
  unrelated projects (GPIO, I2C, SPI, UART, CAN, DFU, logs, ...); units, numbers, versions, dates and common errors
  are ww_base's. A framework crate or test never depends on it: tests use stand-ins (`tests/skipped_dep_api`).
- **`crates/model/ww_self/`**: the API model AST (introspection, snapshots), with ww_base's `ww_global` (the global type
  ID registry); versioned like API crates (`docs/evolution/crate_layers.md`).
- **`crates/model/ww_snapshots/`**: finds API snapshots by crate name and version (`docs/evolution/snapshots.md`): sets
  embedded at build time (`ww`, the Python wheel), `~/.wire_weaver/snapshots/`, Cargo's sources on disk, then crates.io
  or the crate's repository (`ureq` with `rustls`; its provider `ring` is C and assembly, see "Native code"). Every
  crate keeps its own `api_snapshots/`; codegen leaves types known from a dependency's out of a device's introspection
  data and the client puts them back. After changing a type in `ww_tap`, `ww_link`, `ww_timebase`, `ww_trace_context`,
  `ww_arming` or `ww_client_server`, run `just save-snapshots` (a test fails otherwise). It refreshes the crate's
  current version, right only for a version never published (`cargo info --registry crates-io <crate>`): bump a
  published one first.
- **`examples/`**: paired `<name>_api` (trait and types, `no_std`) and `<name>` (server and client) crates, the
  project shape users copy (`docs/api/folder_structure.md`); `examples_mcu/` has firmware per board.
- **`tests/`**: one integration-test crate per feature, each with a `<name>_api` companion: the best place for minimal
  working examples of a macro argument or type (`tests/quantities_api` for units). `tests_common::start_device`
  runs the server on `ww_device::Server` in a thread through the real host event loop (`drop_requests`, `send`).
  `tests/conformance` is the conformance matrix.
- **`fuzz/`**: framer, link, introspection and series fuzz targets (`just fuzz-*`); shrink_wrap's and ww_tape's are in
  their repositories.

## The core pattern

A trait is declared with `#[ww_trait]` (`#[ww_api_root]` for the top one) in an API crate that depends on `ww_api`
(`use ww_api::prelude::*`), never on `wire_weaver`. In a server or client crate, which depends on `wire_weaver`,
`ww_codegen!(my_api :: MyTrait for MyStruct, server = true, client = "...", no_alloc = .., use_async = ..,
method_model = "..", property_model = "..")` re-parses its source and generates serdes and dispatch (server) or call
builders (client).
Types crossing the wire use `#[derive_shrink_wrap(..)]` (directives in `docs/serdes/derive_reference.md`). Grep
`tests/*_api/src/lib.rs` for a worked example of any combination before writing codegen-invoking code.

## Server handlers: scaffold and sync with the API

Handler names and signatures depend on the `ww_codegen!` arguments, so don't write them by hand: `ww api scaffold
<api_crate> [--root Trait]` prints the struct, a stub per handler and the matching `ww_codegen!` call; `--root` takes
a module path in a crate with several roots (`--root wire_v2::Thermo`, EVO-37). Pass the same options as the target
`ww_codegen!` (`ww api scaffold --help`: `--use-async`, `--method-model`, `--medium`, `--alloc`, ...).

To bring an existing server in line after the API changed:

1. Read the options from its `ww_codegen!(api :: Trait for path::Server, server = true, ..)` call.
2. Run `ww api scaffold` with them into the scratchpad: the expected handler list.
3. Collect the existing handlers from every `impl Server` block, in any module or file.
4. Compare by name, then signature; equal is what compiles the same (paths vs imports, elided vs `'_` lifetimes,
   `impl EventOut` vs a generic bound, parameter names).
5. Edit in place: add missing stubs next to their trait level, fix signatures keeping bodies and parameter names, add
   missing `value_on_changed` fields. Don't delete unexpected handlers; list them for the user.
6. `cargo check` the crate and point out body errors from changed signatures.

Every handler takes `cx: &mut Context<'_, impl EventOut, Medium>` (`BlockingEventOut` for `use_async = false`)
after `&mut self`; deferred methods answer later with `<method>_send_return(out, cx.reply_to().seq, ..)`. A handler
of `-> Result<T, E>` returns `Result<T, wire_weaver::Error<'_, E>>` (a common error or the API's own, `?` takes
both); one without a `Result` returns `T` or `Result<T, CommonError<'_>>`; properties the same way (STD-16).

## Compatibility

Read `docs/evolution/versions.md`, `rules.md`, `rules_api.md`, `rules_settings.md` and `crate_layers.md` before any breaking change, wire or Rust API, in
any crate: they explain the crate layers (`shrink_wrap` → ww_base → `ww_stdlib` → framework → user API), why a `shrink_wrap`
break cascades, which framework code is wire-defining (`ww_framer`, `ww_link`, `ww_client_server`, codegen), and
which version position to bump. Types default to unsized and evolvable (fields appended with `#[default = ..]`);
`final_structure`, `self_describing` and `sized` trade that for size and can't be undone. A type used in an API is
part of its SemVer contract. Use `ww api check` / `ww api diff` rather than eyeballing. Tell the user when a change
breaks the wire. Which devices and hosts that affects comes from our internal device/host tracking; nothing listed
means a break costs only its CHANGELOG entry and its `EVO-n` item.

Calls and files differ. A call lives only while both sides run: they are built together, or they meet at the
handshake, which catches a break or picks a compatible shape. Nothing sent in the old shape outlives the change, so
`w0`'s "breaks allowed" costs nothing there. A file (a settings record in flash, a tape, a log ring, a saved value)
outlives the build that wrote it, and its reader meets it later with nobody to negotiate with. Generated code reads
one fixed shape: it can refuse an old file only if the file says what it is, otherwise it misreads it. So types
that are stored (settings records, files, tapes, log rings) come from a crate on `w1` or later, never `w0`. On `w1`
the checker compares `#[derive(Settings)]` groups with their snapshot slot by slot (`rules_settings.md`); `w0` warns.
A writer states a stored type's wire version with `SOURCE_WIRE` (`source_bundle!()`) or `ww_api::wire_version!()`
(EVO-91), which read the manifest's line; they replace a hand-written `VERSION`.

Pinned signatures (the `nucleo_g0b1re_api` evolution fixture's, in ww_stdlib) are refreshed by `ww api refresh-pins`,
never edited by hand; `tests/stdlib_evolution/pins/` holds a byte-identical copy of its snapshot for the
`ww_timebase::Clock` pin.

`ElementSize::Sized { size_bits }` is the bits of the value's own fields, padding excluded (`struct { a: bool, b: u8 }`
is 9 bits in 2 bytes): for byte counts, run a real `to_ww_bytes()`.

## Editing `docs/`

- `just build-docs` runs zensical's link and anchor checker over the whole site; new warnings are bugs to fix. It
  writes `site/` and wipes the cache in the checkout it runs in, breaking a `just serve-docs` there (`pgrep -af
  "zensical serve"`); a session's own worktree is fine. `rm -rf site/` when done.
- Anchors: the heading lower-cased, apostrophes and dots dropped, every other run of non-alphanumerics collapsed to
  one `-` (``### `ww_repr = <repr>` (enums only)`` is `#ww_repr-repr-enums-only`); grep the built `site/` if unsure.
- A new page needs a reading level in its front matter (`level: basic`, `advanced` or `nomicon`, `docs/intro/reading.md`, for writers `docs/reference/for_writers.md`)
  and an entry in `zensical.toml`'s `nav`, in the part of its level (Introduction and Basic, Advanced, Nomicon;
  Reference, Articles and Comparisons outside that order). `just book-check` (`book_checks.toml`, also in `just test`) fails a
  step down, a page without a level, a page listed twice and a generated file no page includes.
- Code on a page is an include of a marked section of a compiled source (`// --8<-- [start:NAME]`, `--8<--
  "path:NAME"`); only a Nomicon page may show a sketch (`title="sketch: ..."`). A page not rewritten yet keeps its
  bare `rust` fences, counted in `book_checks.toml`: lower the count as they go, never raise it. What a reader
  sees when running an example comes from a test calling `book_outputs::check` (name it `book_output_*`) into
  `docs/generated/`; `just book-outputs` writes them again.
  Firmware budgets (`docs/generated/measured/`) come from `just book-budgets`, run on committed sources.
- A directory added to or removed from `examples/` or `examples_mcu/` changes its entry in
  `docs/examples/catalogue.toml` (`tests/book_examples` checks it and writes the examples pages).
- Figures (`docs/reference/for_writers.md` "Figures"): inlined SVGs in `<figure class="vz-figure" markdown="0">`
  with a caption, classes of the kit's `vz-figures.css` only; hand-drawn ones in `docs/figures/`, generated ones
  drawn with `book_outputs::svg::Svg`. `[figure_waivers]` in `book_checks.toml` only shrinks.
- A term a page defines goes into `docs/glossary.toml` (`[[term]]` in prose), an abbreviation into
  `docs/abbreviations.toml`.
- Claims about bytes or bit layout are never hand-derived: run a temporary `examples/scratch_*.rs`
  (`cargo run --example scratch_*`), copy the output, delete the example.

## Changelogs, commits and versions

- Every user-visible change gets an entry under `## Unreleased` in the `CHANGELOG.md` of each affected crate, in the
  same change (`### Breaking`, `### Features`, `### Fixes`; name the public items; for breaking changes say
  what users must change). Create the file if a crate has none. The root `CHANGELOG.md` is the project's history: one
  summary line per change under `[Unreleased]` pointing at the crate changelogs, a summary section per release; don't
  run `git cliff -o` over it. "What's new" is answered from these changelogs, with FEATURES.md for status.
- Commits use Conventional Commits with a scope (`feat(usb): ...`): a short imperative summary, a blank line, a body
  saying what and why, a bullet per crate or area. Work happens on a session branch, one commit
  per finished step with its changelogs. It lands on main when the user agrees; publishes, OTA and prod
  wait for the user.
- Session commits and landings don't bump versions. Releases follow the landing rules: a stretch of `next` that
  reaches main gets one (`perch release` on `next` before the move). Users take wire_weaver by git, pinned in
  `Cargo.lock`, so a version only marks a point; no crates.io publish without Roman's ask. In a release, a changed crate gets its **minor** bumped (pre-1.0 the breaking
  position), except wire-compatible additions to API crates (`*_api`), which bump patch; once per release cycle (skip it when the version is already above
  `cargo info --registry crates-io <crate>`); never-published crates and docs/CI-only changes stay. Crates with
  `version.workspace = true` share the root `[workspace.package]` version; path dependencies carry the version in the
  root `[workspace.dependencies]`, also in `docs/` strings and `mcu/Cargo.lock` (`just check-mcu`). For API crates
  the version is the API's identity (`docs/api/folder_structure.md`): never skip it.
- After `perch release`, before the release lands: `just save-snapshots` for the new versions, `just book-outputs`
  (outputs print versions and sizes; a version number above 7 is one nibble longer on the wire), and every
  `Cargo.lock` outside the root workspace (`examples/*`, `examples_mcu/*`, `mcu/`, `fuzz/`, `crates/device/ww_wasm/`,
  `crates/tools/wire_weaver_tool/`) updated until `cargo metadata --locked` passes in its directory, then
  `just wasm-modules`
  (the committed module images change with the lockfile; `just check` compares them). Then the full `just test`.
- Dependencies and metadata live in the root workspace: crates inherit `authors`, `edition`, `license`, `repository`;
  every in-repo crate and every external crate used by more than one member is in `[workspace.dependencies]` and used as `dep.workspace = true`. A workspace entry with
  `default-features = false` makes members list the defaults they need (usually `["std"]`); the reverse doesn't work.
- CLIs print version, git SHA and build time in `--version` (`tool 0.4.2 (a1b2c3d-dirty, built 3 Oct 2026 18:20)`)
  from a small `build.rs` without extra crates; firmware reports the same through `fw_info`.
- CLI look and behaviour (help, completion, output, colour, errors and exit codes, progress, prompts, --version):
  follow the CLI UX guide, `~/git/vhrd_cli/docs/ux-guide.md`
  (https://github.com/vhrdtech/vhrd_cli/blob/main/docs/ux-guide.md); the rules every UI shares are vhrd_egui's
  guide section 2, "rules for every UI"
  (https://github.com/vhrdtech/vhrd_egui/blob/main/docs/ux-guide.md#2-rules-for-every-ui). Repo-specific rules
  here win where they are stricter.

## Naming

`wire_weaver_` crates implement the framework itself; `ww_` crates are built on it as reusable types, traits and
tools: use `ww_` for anything meant to be reused across projects.
