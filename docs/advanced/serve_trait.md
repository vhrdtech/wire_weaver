---
level: advanced
---

# Serving a trait

The door lock of [The same API in process](in_process.md) has a local implementation, `LocalDoorLock`, that callers
in the same process use through its [[local trait]]. The same implementation can also be served to remote [[clients]],
as the job queue is served in [A service on the PC](pc_service.md). Writing a handler per item would repeat what the
trait already says. `serve_trait` generates the [[server]]'s [[handlers]] instead, each calling the trait on one shared
service.

## The server

A [[server]] of a trait is a struct with the shared service and the [[connection]]'s [[pumps]]. It implements `Serves`, which
hands out both, and the `ww_codegen!` call names the trait with `serve_trait`:

```rust
--8<-- "examples/door_lock/src/server.rs:server"
```

It is served on `wire_weaver_server` like any other [[backend]], every connection with a server of its own around the
same `Arc`:

```rust
--8<-- "examples/door_lock/src/tests.rs:serve"
```

The test of [One call site](in_process.md#one-call-site) runs its call site against this server through the [[client]].
It gives the same report as the local lock.

## What the generated handlers do

| Item | Handler |
|------|---------|
| method | `&self`, calls the trait's function with `cx.call()` and the decoded arguments |
| property read | `get_x(&self, ..)`, calls `read_x` |
| property write | `set_x(&mut self, ..)`, calls `write_x` |
| stream | the open calls the trait's function and adds the `ItemStream` as the connection's pump; the close removes it |
| sink | the first write or the open calls the trait's function with an `ItemSource` fed by the host's writes; the close ends it ([Sinks](#sinks)) |
| counted or reliable stream | the open and the resume call `<name>` and `<name>_resume`, answer with the session of the first item and add the rest as the connection's pump, each item with the head its position makes; a `Resend` calls `<name>_resume` again; the status says where the pump is. A reliable stream isn't polled while a window is on the way: the service waits for a slow reader |
| observed property | `watch_x`, called when a host starts [[observing]]: adds `observe_x`'s stream as a watch of the connection's pumps ([Observing](#observing)) |
| nested level | each of its handlers reaches the level through the accessors from the service, then calls the level's function |
| array element | the element's index from the request, the array's index type through `TryFrom<u32>` |
| valid indices | `<array>_valid_indices`, asked before every request under the array |
| keyed array | `index_of` and the key's read call `<array>_index_of` and `<array>_key`; the `keys` stream is a pump of `<array>_keys` |

The rules that follow from it:

- **Order.** Calls and reads take `&self`, so the [[requests]] of one [[connection]] run side by side, started in the order
  they came. Writes and [[stream]] opens run alone, after the requests before them finished ([The order of
  requests](service_requests.md#the-order-of-requests)). A write followed by a read is never reordered. The items of
  a [[credit sink]] and the Acks of a [[reliable stream]] don't wait for running calls, so data keeps flowing beside a slow
  call.
- **Who asked.** `cx.call()` is the request's `CallContext`: the [[peer]] the [[transport]] saw, the connection, the caller's
  trace and what is left of its deadline. The implementation decides by it as it does in the same process. The door
  lock's `unlock` therefore refuses a [[client]] on an IP address ([Deciding by the
  caller](call_context.md#deciding-by-the-caller)).
- **Deadline and cancel.** The [[server]] drops a call's future at the request's deadline or on the client's cancel.
  The implementation then stops at the `.await` where it waits.
- **Errors.** `Ok` is the answer, and `CallError::Api(e)` the API's error. Every other error is answered with its
  kind: `Denied`, `DeadlineExceeded`, `Cancelled`, `Overloaded`, `Unimplemented`, or the [[common error]] the
  implementation returned. `Unavailable`, `MessageTooBig` and `Internal` are answered as `Internal`. A client of an
  older `ww_client_server` sees the kinds it doesn't know as an unknown error.
- **Indices.** An index outside `<array>_valid_indices`, or one the accessor refuses, is answered `BadIndex`. The [[pump]]
  of an [[array]]'s stream is named by the stream and the element's indices, so two elements' streams run side by side.
- **Streams.** Every connection gets its own `ItemStream`. Sharing items between clients is the implementation's
  business: the door lock uses a `broadcast` channel. The pump ends at the stream's end or its first error and closes
  the client's stream, so the client's `ItemStream` ends there too.

## Observing

A `+observe` [[property]] is observed through the trait's `observe_<name>`. When a host starts [[observing]] it, the
server calls the function once for the [[connection]] and keeps the stream as a watch in its [[pumps]]. Each item marks
the property changed. The server then reads the value with `read_<name>` when it is due and sends it, as a device does.
When the host stops observing, the server drops the stream. A function that fails refuses the host's request with its
error, and nothing changes.

The server keeps what the host observes in the generated `ObserveState`, so a [[backend]] with `+observe`
properties adds one, returns it from `observe_state` and wires three of the backend's functions:

```rust
--8<-- "tests/serve_trait/src/levels.rs:backend"
```

`wait` completes when a watch has a change, `next_wake` is when an observed property is due, and `poll` sends what
is due. Observing a level under a [[mount]] slot is not part of the trait. The batched `Samples` mode of
`+observe+batched` properties needs a sample per item, which the watch doesn't give, so such a server serves the
other modes.

## Sinks

A [[sink]] is served as one call of the trait's function per session, run as a [[pump]] of the [[connection]]. The
host's writes go into a queue that the function reads as its `ItemSource`. The host's close ends the source once the
function read what was queued. The call outlives the handler that started it, so the [[server]] needs an owned handle
to the service, and it implements `ServesSinks` besides `Serves`:

```rust
--8<-- "tests/serve_trait/src/lib.rs:serves_sinks"
```

`SinkLimits` sets how much waits for the function to read:

- **Plain sink.** At most `items_queued_max` items wait. A write past that waits for room, and since writes run alone,
  the connection's next [[requests]] wait with it. A plain sink has no other back pressure: the host sends as fast as
  the connection takes it.
- **Credit sink.** The host may send `credit_bytes` ahead, raised to the largest item and capped by `ww_stream`'s
  `MAX_WINDOW`. Every item the function reads gives its bytes back, and the pump sends the host the new credit. The host
  waits for credit, so the connection stays free.
- **The function's end.** A function that returns before the source ended ends the session: the server drops later
  writes until the host closes the sink. Its result reaches nobody, since a sink has no answer.
- **A new session.** The host's next open ends the previous source and calls the function again. A plain sink also
  starts again at its first write after a close.

## Batched streams

A batched stream is in the trait as its items, one at a time ([The same API in process](in_process.md)). The
generated handlers pack them into batches, as a device's batcher does, and send each batch as one event. A batch
goes out when it is full, when its first item is as old as the max age the host asked for, before a gap in the
positions, and when the items end. The host's ask is clamped to what the server allows. The server sets both
limits in `Serves::batch_limits`, which returns `BatchLimits::DEFAULT` unless it is overridden:

```rust
--8<-- "tests/serve_trait/src/batched.rs:batch_limits"
```

Items that come less than the max age apart go out together, sent when the first of them is as old as the max age:

```rust
--8<-- "tests/serve_trait/src/batched_tests.rs:sealed_by_age"
```

A request by path gives a batched stream's items one by one, whether it reaches the trait or a device. Each timed
item is the bytes of its `Timed` value, the time with the value.

## What `serve_trait` sets

`serve_trait` sets the [[handlers]]' shape itself: `use_async = true`, [[owned]] arguments (`no_alloc = false`), calls and
reads shared (`receiver_model = "_=shared"`), immediate [[methods]], and getters and setters. Leave out those arguments.

Items the trait leaves out ([What the trait leaves out](in_process.md#what-the-trait-leaves-out)) are handlers written
by hand beside the generated ones, in another `impl DoorLockServer` block. `ww api scaffold --alloc --use-async
--receiver-model "_=shared"` prints their signatures. A [[mount]] slot's handlers, `get_<slot>_presence` and
`<slot>_request`, are written by hand too ([Mount slots](in_process_levels.md#mount-slots)). Firmware keeps its hand-written handlers, since the trait's
owned types and boxed futures don't fit it.

## Where to go next

- [A service without `Send`](serve_not_send.md): the trait and its [[server]] for a program on one thread.
- [Who may call](service_access.md#the-same-hook-in-the-same-process): one hook for local and remote callers.
