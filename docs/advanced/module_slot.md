---
level: advanced
---

# A module slot

`ww_device::mount` serves a slot from a [[mount module]] without a heap. It has three parts. `Module` is the trait a mount module implements. `ModuleSlot` holds one module for one front [[connection]], with every buffer it needs. The parent's [[handlers]] of the slot call the `ModuleSlot`, as the media box's handlers call its [[forwarder]].

## The `Module` trait

A [[mount module]] is bytes in and bytes out, so an interpreter can implement the trait from its host calls:

- `model()` returns the module's model: its [[server]]'s [[introspection]] data, without docs and uncompressed.
- `process(request, events, reply)` serves one [[request]] at the module's own absolute path, and writes the reply into `reply`.
- `poll(events)` gives the module a turn outside of a request, for [[stream]] items, [[observed]] updates and deferred replies.
- `unsent()` tells the module that the parent refused one of its events. It does nothing by default.

A server linked into the firmware implements it in a few lines. The `qemu-mount-module` bench in `examples_mcu/mcu_qemu` serves the hub of `mount_backend_api` as a module:

```rust
--8<-- "examples_mcu/mcu_qemu/src/bin/mount_module.rs:module"
```

`Linked<S>` does the same for any server generated with `use_async = false`: it takes the server and its `WW_SELF_BYTES_NO_DOCS`. Every generated server has that [[constant]], and it takes flash only where it is used. A wasm module implements `Module` through `ww_wasm`, as [Wasm in a slot](wasm_slot.md) shows.

## The slot

`ModuleSlot<M, MSG, OUT>` holds a [[mount module]] of type `M`. `MSG` is the longest message in and out, normally the front link's message limit, and `OUT` is the room for the module's [[events]] in one turn. An event gets the slot's path in front, so the module may send one a few bytes shorter than `MSG`: `Outbox::max_message_len` tells how long. The slot is big, so it lives in a `static`, built in place by `ModuleSlot::init`:

```rust
--8<-- "examples_mcu/usb_stm32h725ig/src/bin/wasm_slot/main.rs:slots"
```

```rust
--8<-- "examples_mcu/usb_stm32h725ig/src/bin/wasm_slot/main.rs:init"
```

A `static` of `ModuleSlot::new()` works too, but the linker places it in `.data`, so its whole size also takes flash. The padding bytes between its fields keep it out of `.bss`.

`load(module)` puts a module into the slot and returns the one loaded before, and `unload()` takes it out. At `load`, the slot reads the crate, version and [[wire version]] from the model once, and hashes the model itself. That hash is the [[server]]'s own `API_HASH_NO_DOCS`.

A generated [[client]] of the module's API therefore takes the slot's API as known. A client that sees a new hash after a reload learns this slot's API again, and only this slot's. The parent's hash and the other slots stay as they were.

## The parent's handlers

The parent answers the slot's `presence` from the slot, and hands each [[request]] below it to the slot's `forward`. The wasm slot firmware wraps `forward` to count its cycles and stack. Without the counting, it is `self.wasefire.slot.forward(cx, &request).await`:

```rust
--8<-- "examples_mcu/usb_stm32h725ig/src/bin/wasm_slot/main.rs:handlers"
```

`forward` sends the module's [[event]]s through `cx` and returns the module's reply as `MountAnswer::Replied`, the request's own reply. So a reply as long as the parent's message limit needs no room in `event_scratch`. One case does: a [[request]] by a [[global trait path]] is rewritten at the end of `scratch`, and a reply longer than the rest goes out as an [[event]]. So make `event_scratch` as long as the longest reply to such a [[request]], or the client gets `ResponseSerFailed` for a call that ran. The answer borrows the slot. A handler that uses the slot after the module's turn, as the wasm slot firmware does to mark the `presence` changed, calls `start_forward`, then returns `answer(forwarding)`.

A blocking parent calls `forward_blocking` and `poll_blocking` instead. The parent's [[event]] loop gives the slot its turn, and marks the slot's `presence` changed when `take_changed()` says so:

```rust
--8<-- "examples_mcu/usb_stm32h725ig/src/bin/wasm_slot/main.rs:turn"
```

Several [[clients]] can have the same [[stream]] open or the same level [[observed]]. What they share ends with the last of them:

- The slot answers the `Close` of any other client itself, and the [[mount module]] doesn't hear of it.
- An empty `Observe` of any other client reaches the module as a patch that changes nothing. The answer tells what the level still sends.
- A client that went away without a word counts as closed. `poll` asks `out` which connections are gone (`EventOut::is_gone`), and the sink of a `ww_device` server knows.

A firmware that polls the slot with `server.sink()`, as above, has nothing more to do. Two others have to tell the slot themselves:

- A firmware with an `EventOut` of its own passes `is_gone` on to the sink, or calls `connection_lost()` when a session goes down.
- A firmware that serves one slot over several servers calls `link_lost()` once all their sessions are down. Each server numbers its connections from 1, so a number alone doesn't name a client there.

`link_lost()` ends everything at once. The slot sends the module a `Close` for each open stream and an empty `Observe` for each observed level. A slot tells 7 clients with something open apart, and what an eighth opens stays open until `link_lost()`.

All [[clients]] together have at most 8 streams open and levels observed under one slot (`CLOSABLE_MAX`), and the slot refuses one more with `Overloaded`. Two clients with the same stream open take the room of one.

When the parent's `EventOut` refuses an [[event]] of the module, the slot counts it and calls the module's `unsent()` before the next `poll`. A module that sends the last value of something, as a registry does, sends it again.

`presence` is `Up` with the [[mount module]]'s API while a module is loaded, and `Absent` otherwise. When a module is replaced or unloaded, the slot answers the old module's requests `Unavailable`. The old module's [[streams]] and [[observed]] levels get a `Close` [[sideband]], as when a [[backend]] process goes.

A [[request]] names the API that it was built for, and the slot checks the name before the module gets the request. After another module took the place, a late request for the old one is answered `MountChanged`. So is a request that names no API, such as one from a program built before 0.29.0. A module that is loaded again with the same API gets the late requests, and `load` in `presence` counts one more. [Which API a request is for](mounts.md#which-api-a-request-is-for) says what a program does then.

## Global paths into modules

A [[global trait path]] reaches a [[mount module]]'s traits as it reaches a [[backend]] process's, in the same order:

1. the firmware's own tree first;
2. then the slots in path order;
3. inside a module, the first trait depth first, never under a [[resource]] [[array]], in a compatible version of its crate.

The parent's backend rewrites such a [[request]] in `global_into_mount`, before dispatch. `ModuleTraits` does the rewrite with no heap, given the generated `has_global_trait` and the `api` path of each slot:

```rust
--8<-- "examples_mcu/usb_stm32h725ig/src/bin/wasm_slot/main.rs:global"
```

`ww_device`'s `Server` and `blocking::Server` call it for every request. The generated dispatch then routes the rewritten request to the slot's [[handler]]. The slot reads a module's traits from its model once, at `load`, into a table of fixed size. Reaching an item of the model decodes everything before it, so a walk per request would cost a decode each time. A request that doesn't fit the server's `scratch` with the slot's path is answered `ResponseSerFailed`, and no [[handler]] runs. A request with an absolute path is only peeked at, which costs every request about 500 instructions.

## Where to go next

- [What the slot checks](module_checks.md): what the slot checks, counts and refuses, since a [[mount module]] is untrusted code.
