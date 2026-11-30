---
level: advanced
---

# Sending without being asked

A service also sends on its own: [[stream]] items when something happens, and the values of [[observed]] [[properties]] when
they change. A device does this in its main loop, between [[requests]]. A service on the PC sends stream items through
[[pumps]], which run whatever else runs, and everything else in the functions of the `Backend` trait. This page shows both
with the job queue's `printed` stream and `paused` property.

## Streams are pumps

A [[pump]] is a [[stream]] of items that the [[connection]] serializes and sends as they come, also while calls run. A stream's
open [[handler]] adds one to the connection's `Pumps`, and its close handler removes it. The job queue's `printed` stream
follows the queue's `printed` fanout:

```rust
--8<-- "examples/job_queue/src/backend.rs:printed"
```

The [[backend]] keeps the handle that comes with `Connection::pumps`. A pump starts once the answer of the [[request]] that
added it went out, so the [[client]] knows the stream before its first item. It waits while the connection's [[event]] queue
is full, and it ends with its stream or with the connection, whichever ends first. An item longer than the link's
message limit is skipped.

`add_ending` adds a pump that sends one more event when its stream ends, such as the stream's `Close` [[sideband]]
(`stream_data_ser().printed_sideband(StreamSideband::Close, buf)`). The client's stream then ends with it.

## The backend's own turn

The `Backend` trait has four functions for the rest, such as [[observed]] [[properties]] and what a [[client]] leaves behind:

| Method | What it is for |
|---|---|
| `wait` | Completes when the backend has something to send. The connection waits on it while no request runs. |
| `next_wake` | The time the backend wants to send next, such as the time an observed property is due. |
| `poll` | Sends what is due. It runs after every request, when `wait` completes and at `next_wake`. |
| `end` | Lets go of what the client held, once the connection ends. |

All four have defaults that do nothing, so a [[backend]] that only answers [[requests]] needs one line: `impl
wire_weaver_server::Backend for MyBackend {}`.

`wait` is dropped whenever a request arrives, so it must be cancel-safe: anything it took in before it was dropped
stays in the backend. `poll` always runs to its end before the next request starts. All four take `&mut self`, so
they run only while no request runs, shared ones included.

## One value for all clients

An [[observed]] [[property]] of a service usually belongs to the service, and any [[client]] may change it. Each connection has
its own `ObserveState`, because each client chooses what it observes and how often. A write therefore has to reach
the [[backends]] of the other [[connections]].

`Fanout<T>` carries such news. It gives every subscriber a queue of its own. A subscriber that reads slowly loses its
oldest items and learns how many, and it never delays the sender or the other subscribers. The job queue's write of
`paused` sends on the queue's `paused_changed`:

```rust
--8<-- "examples/job_queue/src/backend.rs:paused"
```

Every backend subscribes to it when it is made, and the backend's turn marks the property changed and sends what its
[[observers]] are due:

```rust
--8<-- "examples/job_queue/src/backend.rs:turn"
```

[Observing values](../basic/observing.md) explains `ObserveState`, `mark_changed_<name>` and `poll_properties`. A
`Subscription` is also a `Stream`, so a [[stream]] that every listening client follows is a [[pump]] over one, as `printed`
is.

## When a connection ends

A [[client]] may hold something in the service while it is connected. It may be a lock it took, keys it pressed, or a
region of the screen it covered. A job queue client holds the queue with `hold`. When the [[connection]] ends, the [[backend]]'s `end`
function lets go of it, as the `end` above releases the hold.

`end` runs once, after the last [[request]] of the connection ended and before the backend is dropped. It runs whatever
ended the connection: the client left, its link timed out, or the [[server]] shut down. The client hears nothing from
`end`, since its link is gone already.

The server gives `end` at most `shutdown_grace` and then drops it. A backend that waits on something that never
comes therefore can't hold up the server. `end` doesn't run when the connection's future itself is dropped before it finished. That happens
when the program drops the future of `serve`, or aborts a task that [`accepting`](pc_service.md#connections-as-tasks)
handed out.

## Where to go next

- [Serving a trait](serve_trait.md): a service whose [[handlers]] are generated from a [[local trait]].
- [A service without `Send`](serve_not_send.md): a service on one thread, with its state in `Rc`.
