---
level: advanced
---

# Wasm in a slot

`ww_wasm` runs a WireWeaver [[server]] compiled to `wasm32-unknown-unknown` as a [[mount module]]. The module is an ordinary server generated with `use_async = false`, and the firmware runs it with an interpreter. `ww_wasm` supports two interpreters, with different costs. `WasefireModule` runs wasefire-interpreter (feature `wasefire`), and `WasmiModule` runs wasmi (feature `wasmi`). `ww_wasm` is a workspace of its own on nightly Rust, because wasefire-interpreter needs it.

## The guest

The guest is the calculator of `examples_mcu/wasm_module`. Its [[server]] is generated as for any firmware, `no_alloc` and blocking:

```rust
--8<-- "examples_mcu/wasm_module/src/lib.rs:server"
```

`ww_wasm::guest_module!` exports it with the module ABI, given the server's model and the length of its buffers:

```rust
--8<-- "examples_mcu/wasm_module/src/lib.rs:guest"
```

The ABI is small:

- The guest exports its memory, `ww_request`, `ww_reply` and `ww_buf_len` (its buffers), and `ww_process(len)`. It may export `ww_poll`.
- It imports `ww.event(ptr, len)` for its [[events]].
- The model is the server's `WW_SELF_BYTES_NO_DOCS` in a custom section, `ww_model`. The host reads it without running the module.

The host copies each [[request]] into the guest's buffer and the reply out of it, and checks both against the buffer's size. A trap, wasmi running out of fuel, or a reply outside the buffer is a `ModuleError::Fault`. The slot then unloads the module, and the parent goes on.

`just wasm-modules` builds the guest for both of its APIs, `wasm_module_api` and `wasm_module_api_evolved`. wasefire-interpreter needs the binary prepared on the host first, and `ww-wasm-prepare` adds its side table; the recipe does that too.

### Building the module images on different hosts

`wasm32-unknown-unknown`'s LLVM backend orders and inlines functions differently by host (one more or fewer function, different local-variable numbering), even from the identical rustc commit and LLVM version: two hosts' raw builds of the same source and `Cargo.lock` are not byte for byte equal, though the active data segments, the imports, the exports and the `ww_model` custom section are. Nothing in `wire_weaver`'s own code, build scripts or proc macros causes this; it is `wasm32-unknown-unknown`'s codegen itself. For that reason the committed images (`examples_mcu/usb_stm32h725ig/modules/*.wasm`) are built and compared byte for byte only on `x86_64-unknown-linux-gnu` (CI's host, `ubuntu-latest`): `just wasm-modules` refuses to write them elsewhere. `just check-wasm-modules` still builds the guest on any host; on one other than `x86_64-unknown-linux-gnu` it instead checks the parts that don't depend on the backend's ordering (`ww-wasm-compare`), and says the full byte-for-byte check runs in CI.

## The interpreters

Each of the firmware's slots runs one interpreter. Loading a module instantiates it with that interpreter, then hands it to the slot. wasefire-interpreter takes the memory the module gets:

```rust
--8<-- "examples_mcu/usb_stm32h725ig/src/bin/wasm_slot/main.rs:wasefire"
```

wasmi takes `Limits`: the room for [[events]], the memory, the table, the stack, the recursion depth and the fuel.

```rust
--8<-- "examples_mcu/usb_stm32h725ig/src/bin/wasm_slot/main.rs:wasmi"
```

The two differ where it matters for a firmware:

| | wasefire-interpreter | wasmi |
|---|---|---|
| a module that loops | never returns: the server task hangs with it (`SRV-86`) | stopped by `Limits::fuel`, a fault |
| allocation at load | the memory it is given | everything a call needs: every function translated, the whole stack, the event queue |
| allocation in a call | its thread, frames, locals and values, on every call | its frame stack, grown once per new call depth up to `Limits::recursion` |

wasmi's memory and table growth past `Limits::memory` and `Limits::table` traps. wasmi reserves growth below them fallibly, so a failed one traps too.

Both interpreters allocate, so the firmware needs a global allocator. A failed allocation during a load is a refused load. Some allocations inside a call can't fail gracefully yet, and one that fails panics the firmware (`SRV-87`). `ww_wasm`'s `tests/allocations.rs` counts the allocations of both.

## The example on B135B

The firmware carries both module images in flash and loads them when the host asks. The host side, `examples/wasm_slot`, checks it on the board over USB. `just flash-wasm-slot` flashes the firmware with both interpreters, and `just hw-wasm-slot` runs the checks. For each interpreter, it loads the calculator and calls into it through a view of the slot:

```rust
--8<-- "examples/wasm_slot/tests/b135b.rs:calls"
```

Then it loads the evolved module into the same slot. The view learns the new API, and the firmware's own facts stay as they were:

```rust
--8<-- "examples/wasm_slot/tests/b135b.rs:reload"
```

A trap unloads the module while the firmware answers on, as [What the slot checks](module_checks.md#faults) shows. A second test lets wasmi stop `spin` by its fuel. The firmware unloads a slot's module before it loads the next one: two wasmi modules don't fit its 192 KiB heap at once.

## Where to go next

- [Limits and cost](module_cost.md): the fixed limits, and the flash, heap, stack and cycles that slots and interpreters take.
