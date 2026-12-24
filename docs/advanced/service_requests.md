---
level: advanced
---

# Requests, limits and shutdown

A service on the PC answers many [[clients]], each with many [[requests]] in flight. This page explains in which order the
requests of one [[connection]] run, and how a client's deadline and cancel reach the [[server]]. It then shows what a
server and each connection hold at most, and how a server shuts down.

## The order of requests

The [[requests]] of one [[connection]] start in the order they arrive. The [[client]] sends requests of one priority
in the order they were made, but a request of a higher priority can pass others that still wait to be sent. How they
run depends on the item, as the `receiver_model` of the [[server]] says
([Sync, async and shared handlers](../api/handlers.md)):

- Shared calls and reads run side by side through their `&self` [[handlers]]. A quick call is answered while a slow
  one still runs, and replies come back in the order the calls finish.
- Everything else runs alone: [[property]] writes, [[stream]] opens and closes, [[sinks]], [[observing]], and every item that the
  model leaves exclusive. Such a request waits until the shared requests before it have finished, and the requests
  after it wait until it has finished. A write followed by a read is therefore never reordered.
- In a server made with [`serve_trait`](serve_trait.md), three kinds of requests run beside the calls: the items of a
  [[credit sink]], and the Ack, Query and Resend of a counted or reliable stream. They are taken one at a time, in
  their order, and also while `calls_max` calls run. They still wait for an earlier request that runs alone.

The job queue's `receiver_model = "queued|whoami|paused=shared"` makes `queued`, `whoami` and the read of `paused`
shared. Its `submit`, `cancel`, `hold`, `release` and `clear` run alone, so two jobs a [[client]] submits keep their
order.

A server without a `receiver_model` runs every request alone, one at a time. In every case a slow handler delays only
the later requests of its own connection, never another connection.

A request that runs alone waits for the shared ones before it until they finish or their deadline ends them. One slow
call thus holds up every request after the next write on the same connection, for as long as the call's deadline
allows. An API with calls that take long should make such a call a stream, or the client should send its writes on
another connection.

While a handler runs, the connection keeps working. It reads further requests into a queue and answers the pings of the
link. It also writes out the [[events]] that the handler sends, such as stream items. A handler can send as many events as it
likes before it returns its reply, and the client receives them in order, before the reply.

## Deadline and cancel

A [[client]] tells the [[server]] how long it waits for each request, and the server stops working on [[requests]] nobody waits
for any more:

- **Deadline.** A request carries what was left of the client's timeout when it was sent. The server drops the
  request when that time runs out, whether it still waits in the queue or its [[handler]] runs, and answers
  `DeadlineExceeded`. A dropped handler stops at the `.await` where it waits, and a write that was still queued never
  runs.
- **Cancel.** A client gives up on a request when its timeout passed or the future of a `call()` was dropped.
  It then sends a cancel for it. The server drops the request, queued or running, and answers `Cancelled`. A
  request that finished already is not answered again.
- **Trace.** A client that calls with `with_call_context(&cx)` sends `cx.trace`, the W3C trace context of its span. A
  handler reads it from `cx.call().trace`, next to `cx.call().deadline`.

These terms travel in the request's context, an optional part of the request on the wire. The server says in link
setup that it reads contexts, and only then does a client send them. A firmware never says so, so devices get the
requests as before.

The errors a server answers with (`DeadlineExceeded`, `Cancelled`, `Denied`, `Internal`) reach a client whose
`ww_client_server` predates them as a `UserStr` with the same text. The client maps both forms to the error kind of
the same name. Its own timeout is `DeadlineExceeded` too, so a caller sees one kind whichever side gave up first.

## Limits

`Limits` bounds what a [[server]] and each [[connection]] may hold, and `Server::limits` sets them. The job queue's server
for a small PC:

```rust
--8<-- "examples/job_queue/src/serve.rs:limits"
```

| Limit | Default | At the limit |
|---|---|---|
| `connections_max` | 64 | The server stops accepting. Further clients wait in the listener until a connection ends. |
| `requests_max` | 256 | A request that would go over it, across all connections, is answered with `Overloaded`. |
| `calls_max` | 16 | Shared requests of one connection that run at once. Further ones wait in its queue. |
| `pending_max` | 32 | The connection stops reading. The client's transport pushes back on the client. |
| `events_max` | 64 | A handler waits inside its send until the connection wrote events out. |
| `shutdown_grace` | 5 s | See [Shutting down](#shutting-down). It also bounds each backend's `end`. |
| `disconnect_linger` | 200 ms | See [Shutting down](#shutting-down). |

None of these limits drops a [[request]]. A full queue slows down the [[client]] that filled it, and nobody else.

`requests_max` is the one limit that answers instead of waiting. Back pressure works per connection, so it can't
bound the work of all connections together. A request that would go over that bound is answered with the error kind
`Overloaded` at once, and its [[handler]] never runs. Since nothing ran, the client may send it again later.

On the client the error is `call::ErrorKind::Overloaded`, the same kind as a handler's [[common error]] `Busy`. A
handler's `Busy` speaks about a [[resource]] it guards, and `Overloaded` about the server as a whole.

The longest message is not a limit of the server. It comes from the [[listener]]'s [[medium]] and from the client, and link
setup agrees on the smaller of the two ([Large messages](../api/large_messages.md)). A reply over it is answered with
an error that names both sides' limits.

## Shutting down

When the shutdown future completes, the [[server]] stops accepting [[connections]]. Each connection then answers the
[[requests]] it already has, sends the [[stream]] items that are ready, disconnects its [[client]] and ends.

The client is told the reason the shutdown future completes with. `()` is `DisconnectReason::Shutdown`, and a future
of a `DisconnectReason` gives that one; the ww [[hub]] gives `HubHandover` when a newer hub takes over. Any type that
implements `ShutdownReason` works. A future that never completes is `std::future::pending::<()>()`.

The connection stays open for `disconnect_linger` after the disconnect message. A client that is writing at that
moment then still reads the reason instead of a [[transport]] error. A connection with nothing to answer ends at once.

Requests that are still running when `shutdown_grace` has passed are dropped, and their connections are
disconnected. Each [[backend]]'s [`end`](service_pushing.md#when-a-connection-ends) then runs, again within
`shutdown_grace`. `serve` returns after the last connection ended.

## Where to go next

- [Sending without being asked](service_pushing.md): [[streams]], [[observed]] [[properties]] and what a [[client]] leaves behind.
