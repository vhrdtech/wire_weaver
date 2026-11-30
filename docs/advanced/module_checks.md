---
level: advanced
---

# What the slot checks

A loaded module is untrusted code. It may come from another vendor, or be built from another version of its API than the firmware expects. The slot therefore checks everything the module says before it reaches the parent's `EventOut`, and a module that misbehaves never makes the parent panic. The parent goes on answering its own items, and the slot counts what it refused.

## At load

The model must decode as a `ww_self::ApiBundle` that names a crate for its root. Its crate name, pre-release and build metadata must fit 64 bytes (`IDENTITY_TEXT_MAX`). Otherwise `load` refuses the module, and the slot stays as it was. The module's own word on its hash is never taken: the slot hashes the model itself.

## On every message

- Each [[event]] must decode as an `Event`.
- A reply, or [[stream]] data of a [[request]], passes only under a seq that the slot sent the module and the module hasn't answered yet.
- An event with a path gets the slot's path in front, so it can't reach the parent's own tree.
- A joined path past 16 ids (`PATH_IDS_MAX`), or a message that doesn't fit the slot's buffers, is dropped.
- A reply that doesn't decode is answered `ResponseSerFailed` under its request's seq.
- More than 8 requests in flight (`IN_FLIGHT_MAX`) are refused with `Overloaded`, and a request longer than `MSG` with `ResponseSerFailed`.

The module never sees a request's context. The slot clears it, so a [[client]] can't tell a module who it is.

## Faults

A reply that the module writes outside of the buffer it was given unloads the module. So does a `ModuleError::Fault`: a wasm trap, or a module out of fuel. The slot then answers the module's [[requests]] `Unavailable`, as for an unload, and `presence` turns `Absent`.

The host test of the wasm slot example shows it on the board. The module's `trap` traps, the call fails, the fault is counted, and the slot empties while the firmware answers on:

```rust
--8<-- "examples/wasm_slot/tests/b135b.rs:trap"
```

## Counters

`ModuleSlot::counters` counts what was dropped or refused, as `ModuleCounters`:

| Counter | What it counts |
|---|---|
| `malformed` | events that don't decode, or don't fit the slot's buffer with the slot's path in front |
| `stray` | replies and request data under a seq the module wasn't sent or already answered, and replies without a seq |
| `dropped` | events that didn't fit the outbox |
| `unsent` | messages the parent's `EventOut` refused |
| `refused` | requests refused before the module saw them |
| `lost_answers` | answers of the slot's own that didn't fit their queue: such a request is never answered |
| `faults` | times the module failed and was unloaded |

## Effects

A module's [[effects]] all pass for now: the slot doesn't check what a module may do. Per-module effect caps are planned with peer authentication (`TR-24` in `FEATURES.md`), and will be checked in `ModuleSlot::forward`, before the module sees the [[request]].
