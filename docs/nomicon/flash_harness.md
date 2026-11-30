---
level: nomicon
---

# How flash is measured

The numbers of [What a server costs in flash](../articles/flash_budget.md) come from one recipe. This page shows how
to run it, what it builds, and how it keeps the compiler from removing the code it wants to weigh. Every change to
[[server]] codegen, `shrink_wrap` or the device crates reports its effect here, before and after.

## Running it

```sh
just flash-budget                                   # Cortex-M0+ (thumbv6m-none-eabi)
just flash-budget --targets thumbv7em-none-eabihf   # other cores
```

It builds the `qemu-flash-*` programs of `examples_mcu/mcu_qemu` and reads the flash of each ELF file: every
allocated section with contents. Nothing runs, so you need neither QEMU nor a board. Each [[server]] is built at both
levels firmware ships with, `fw-z` (fat link-time optimization, one codegen unit, `opt-level = "z"`) and `fw-3` (the
same at `opt-level = 3`). Each is also built in both server modes: `use_async = false`, and `use_async = true` with
blocking [[handlers]] (`handler_model = "_=sync"`), as Portwright's firmware is built.

## The servers

The [[servers]] are the roots of [`tests/flash_budget_api/src/lib.rs`]:

- `Floor`: one [[method]], what any server costs.
- `BaseOnly`: a level with two [[resources]] of each kind (calls with and without arguments, a read-write [[property]], a
  [[stream]]).
- `Calls8` / `Calls16`, `CallsArgs8` / `CallsArgs16`, `Props8` / `Props16`, `Streams8` / `Streams16`: that level plus
  8 or 16 resources of one kind at the root. `(size of 16 - size of 8) / 8` is the [[dispatcher]]'s own cost of one more
  resource of that kind.
- `Typed8` / `Typed16`: calls with an argument and an output of types of their own, as in a real API, so each one's
  [[serdes]] is in its cost.
- `MaxLenBounds8` / `MaxLenBounds16`: read-write properties of `MaxLen<&str, N>`, a different bound each (4, 8, ..,
  64), as the bounded fields of a real API rarely share one `N`.
- `Globals8` / `Globals16`: 8 or 16 traits of one method each, the cost of one more trait with its level. They are
  built with [[introspection]] off, so the server itself answers [[global trait path]]s to them.
- `Arrayed` / `Keyed`: a level with a read-only property array, the second one keyed: the cost of one `keyed!`.
- `Observed4` / `Batched4`: the base level plus 4 observed properties, plain or `+batched`. `Batched4` is built with
  samples and with `observe_samples = false`. These servers also run `poll_properties`, so what [[observing]] needs is
  linked.

The mean in the record is over the four kinds with shared types. `Typed*`, `MaxLenBounds*` and `Globals*` stay out of
it, as they add types or levels with each resource.

Here is one of the roots:

```rust
--8<-- "tests/flash_budget_api/src/lib.rs:calls_args8"
```

## Keeping the code in

A compiler removes what it can prove is never used, and merges what is identical. A budget measured on such a program
would be far too small. The [[request]] the [[server]] gets and every value a handler returns therefore go through
`core::hint::black_box`, so no arm is known to be dead. Each handler is `#[inline(never)]` and touches a static of
its own: identical [[handlers]] would be merged, and the arms that call them with them.

```rust
--8<-- "examples_mcu/mcu_qemu/src/flash_budget.rs:handlers"
```

The two servers of a pair also have the same shape. The root of `BaseOnly` holds only a nested level. Adding
[[resources]] to it changes the code of the root level, and the inliner's choices with it. In one early try, the
server function shrank by 560 B when 16 calls were added. So both servers of a pair have resources at the root.

## Checks

The run also looks for code a firmware should not carry unless it asks for it:

| Server | Must not link |
|---|---|
| the largest one | the `Series` codec of observe |
| the largest one | `core::fmt::Debug` of `shrink_wrap::Error`, with its variant names |
| `Batched4` with `observe_samples = false` | the batcher, the outbox and `Series` |
| `Globals16` | the lookup of global trait paths by name, and the names in flash |

The same run ends with the guard against floating-point code. A small firmware that calls every unit operation a device
needs is built for a Cortex-M0 and a Cortex-M4F with each set of number features. A set without floats fails the run
if any `f32`, `f64` or 128-bit routine or a floating-point instruction is linked:

```console
--8<-- "docs/generated/measured/flash.txt:82:98"
```

## Instructions per request

Flash is half of the story, so the same `BaseOnly` [[server]] is also counted in instructions:

```sh
just dispatch-budget
```

It runs the server under QEMU on a Cortex-M3, sends it one [[request]] of each kind and counts the instructions from
`process_request_bytes` to the reply. It prints the length and a hash of each reply too, so a change that alters the
bytes on the wire shows up here.

```console
--8<-- "docs/generated/measured/dispatch.txt:2:10"

--8<-- "docs/generated/measured/dispatch.txt:23:31"
```

??? note "With `use_async = true`"

    ```console
    --8<-- "docs/generated/measured/dispatch.txt:12:21"

    --8<-- "docs/generated/measured/dispatch.txt:33:42"
    ```

Instructions are not cycles. `--cycles` runs the same requests to the same server on an STM32H725 board (Cortex-M7
at 540 MHz, caches on). It prints the cycles of each request, for blocking [[handlers]] only, and replaces the
firmware on that board. More options say where the tools run:

- `--qemu-host HOST` runs QEMU on another PC.
- `--probe-host HOST` runs probe-rs on the PC the board's probe is on, and `--probe VID:PID` names the probe.
- `--no-qemu` skips the instruction count on a PC without QEMU.

## Cycles per request

The cycles come from the DWT cycle counter of an STM32H725IG at 540 MHz, with the instruction and data caches on,
at both profiles. They were measured on 29 November 2026. The first number is the warm run, the smallest of the runs
after the first. The cold run, the first one, is in brackets. The [[dispatcher]] and the code it calls are the same as above,
and every reply has the same length and hash as under QEMU.

```console
--8<-- "docs/generated/measured/dispatch_cycles.txt"
```

- A warm [[request]] takes 1.33 to 1.43 cycles per instruction at `fw-z` and 1.30 to 1.40 at `fw-3`.
- The first request after reset pays for the empty caches: 4208 cycles cold against 2764 warm at `fw-z`, and 3604
  against 1967 at `fw-3`. The other requests are 0 to 534 cycles slower cold than warm, because the first one has
  already loaded the dispatcher.
- `fw-3` is 1.37 to 1.50 times faster than `fw-z` when warm, with 1.34 to 1.47 times fewer instructions.
- At 540 MHz a warm request is 4.9 to 7.4 µs at `fw-z` and 3.6 to 5.0 µs at `fw-3`.

## Finding the bytes

When a number grows, `flash-attribute` finds where the bytes went. It splits the flash of a firmware ELF file with
debug information by inlined function: by crate, by [[dispatcher]] function and by [[serdes]] implementation.

```sh
just flash-attribute path/to/firmware.elf
just flash-attribute path/to/firmware.elf --sites 'BufReader::new'   # one function's bytes, by call site
```

## Where to go next

- [Code a server leaves out](flash_left_out.md): the first measurements, and the code that no longer reaches a
  firmware.
