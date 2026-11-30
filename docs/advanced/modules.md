---
level: advanced
---

# Wasm modules

A firmware can serve a [[mount slot]] from code in its own process: a [[module]]. A module may be a WireWeaver [[server]] compiled to wasm and run by an interpreter, so the firmware can load, replace and unload an API while it runs. It may also be a server linked into the firmware, which keeps the slot's API apart from the parent's. Either way, nothing crosses a link: the slot calls the module with each [[request]] as bytes, and sends the module's replies and [[events]] to the [[client]] with the slot's path in front.

This chapter builds on [Mounts](mounts.md), and a slot looks the same to a client whatever serves it. The example is the wasm slot firmware on B135B, a board with an STM32H725 at 540 MHz:

- `wasm_slot_api` in [`examples/wasm_slot_api/src/lib.rs`] is the firmware's API: a slot per interpreter, and [[methods]] to load, unload and measure.
- `wasm_module_api` in [`examples/wasm_module_api/src/lib.rs`] is the API of the module, a calculator. `wasm_module_api_evolved` adds `mul`.
- `examples_mcu/wasm_module` is the module itself, built to `wasm32-unknown-unknown`.
- `stm32h725ig-wasm-slot` in `examples_mcu/usb_stm32h725ig` is the firmware, and `examples/wasm_slot` the host side that tests it on the board.

The firmware's API has two slots of one API each:

```rust
--8<-- "examples/wasm_slot_api/src/lib.rs:root"
```

And here is the API that a module in either slot serves:

```rust
--8<-- "examples/wasm_module_api/src/lib.rs:root"
```

`add` is the call the interpreters are measured with. `trap` and `spin` show what the slot does with a module that misbehaves.

## The chapter

| Page | What it covers |
|---|---|
| [A module slot](module_slot.md) | `ModuleSlot` in the firmware: loading a module, the slot's handlers, presence and global paths. |
| [What the slot checks](module_checks.md) | A module is untrusted code: what the slot checks, counts and refuses. |
| [Wasm in a slot](wasm_slot.md) | The module ABI, the two interpreters, and the example on B135B. |
| [Limits and cost](module_cost.md) | Fixed limits, and the flash, heap, stack and cycles that slots and interpreters take. |
