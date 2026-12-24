---
level: advanced
---

# Shared and exclusive handlers

A host [[server]] can serve several [[requests]] of a [[connection]] at the same time, so that a slow call doesn't hold up a quick read. Two requests can only run side by side if neither changes the server, so their [[handlers]] take `&self` instead of `&mut self`. The `receiver_model` argument of `ww_codegen!` says which items are such (SRV-65). The test API puts a shared item next to an exclusive one in four places. They are the root, a level, an [[array]] of levels and a [[keyed array]]:

```rust
--8<-- "tests/shared_handlers_api/src/lib.rs:root"
```

The server names its shared items in the same call that sets the [handler model](handlers.md):

```rust
--8<-- "tests/shared_handlers/src/async_server.rs:codegen"
```

A shared handler takes `&self`, so any state it changes sits behind its own lock or atomic:

```rust
--8<-- "tests/shared_handlers/src/async_server.rs:handlers"
```

## Choosing the shared items

- Every item is `exclusive` unless the model says `shared`; `_=shared, motor.*=exclusive` turns it around. The
  patterns work as in `handler_model`, and a pattern that matches no shareable item is a compile error.
- Only calls and reads can be shared: a [[method]], a readable [[property]]'s getter, and the `index_of` and `key` of
  a [[keyed array]]. A property's setter, [[streams]], [[sinks]], [[observing]] and `const` items stay exclusive whatever the model says.
- A shared item's [[handler]] takes `&self`. So does the `valid_indices_<..>` of every [[array]] on its path, and the
  one of a keyed array whose `key` is shared.
- In a [[server]] that sets no `receiver_model`, every handler takes `&mut self`.

With a model, the server gets a second entry beside `process_request_bytes`:

| Generated                                   | Takes          | Serves                                              |
|---------------------------------------------|----------------|-----------------------------------------------------|
| `process_request_bytes(&mut self, ..)`      | every request  | everything, shared items included, alone             |
| `process_shared_bytes(&self, ..)`           | shared ones    | calls, reads, multi calls and multi reads of shared items |
| `is_shared(bytes) -> bool`                  | request bytes  | which of the two entries a request goes to           |
| `runs_beside(bytes) -> bool`                | request bytes  | whether the shared entry takes a request of an open stream or sink beside the calls |
| `reply_room(bytes, limit) -> usize`         | request bytes  | how long a `scratch` the request needs              |

`is_shared` takes no `self`: a runtime asks it while an exclusive [[request]] holds the server. It says yes to a `Call`,
`Read`, `MultiCall` or `MultiRead` of a shared item, on an absolute or a [[global trait path]]. It never says yes to a
request with `seq` 0. The shared entry answers anything else with `OperationNotSupported` at the request site
`err_seq::REQUEST_NOT_SHARED`.

`runs_beside` says yes only in a server made with [`serve_trait`](../advanced/serve_trait.md): to the items of a credit
sink, and to the Ack, Query and Resend of a counted or reliable stream. The runtime gives such requests to the shared
entry one at a time, in the order they came. In any other server it says no to every request.

`reply_room` lets a host runtime keep a short `scratch` for each connection at any message limit. A server with
`no_alloc = false` sends a longer reply from a buffer of its own. It asks for the whole limit for a multi request and a
commit, whose answers can't be written twice; a `no_alloc = true` server always asks for the limit.

The two entries share the code of the level tree, so either one answers a shared request with the same bytes. A
[[deferred method]] can be shared: it keeps its `ReplyTo` behind a lock and answers later with `<method>_send_return`.

`process_request_from` and `process_shared_from` take the [[connection]]'s `origin: &CallContext` before the bytes: its
[[peer]] and connection id. Handlers read it from `cx.call()`, with the request's own `seq` and `priority`. The plain
entries pass a peer that the [[transport]] doesn't identify. A host runtime calls them through
`wire_weaver::WireWeaverSharedApiBackend` ([host server](../advanced/pc_service.md#the-backends-entries)).

A server without a model has the same entries, so a host runtime serves it the same way. Its `is_shared` says no to
every request. Its shared entries answer anything with `OperationNotSupported` at `err_seq::REQUEST_NOT_SHARED`.
A firmware's image is the same size with them (`just flash-budget`).

A firmware doesn't call the new entries. They are generic over the [[event]] sink, so one that isn't called is never
compiled in. `process_request_bytes` stays the same code as without a model.

A shared item whose handler takes `&mut self` doesn't compile: the error points at the `ww_codegen!` call.

```text
error[E0596]: cannot borrow data in a `&` reference as mutable
   = `self` is a `&` reference, so it cannot be borrowed as mutable
```

`ww api scaffold <api_crate> --receiver-model "<model>"` writes `&self` where the model needs it and passes the model
on to the `ww_codegen!` call. `tests/shared_handlers` has a blocking `no_alloc` server and an async one. They cover every path shape: levels,
arrays, a keyed array, [[multi requests]], a deferred method and a global trait path.

## Where to go next

[Large messages and result sets](large_messages.md), the next page, sends a reply that is bigger than one packet.
