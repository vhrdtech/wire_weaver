---
level: advanced
---

# A service on the PC

A device serves one host at a time, so its [[server]] has one link and one [[backend]]. A service on a computer is
different. A daemon, a simulator or a tool with an API of its own has many [[clients]] at once. Each client connects, works
and leaves on its own schedule.

`wire_weaver_server` is the runtime for that case. It takes [[connections]] from a
[[listener]] and serves each of them with the same generated server a device uses.

Nothing changes in the [[API crate]] or in the generated code. A service is built from `ww_codegen!(.., server = true,
..)` exactly as a firmware is, and its clients are the usual generated clients.

This page and the eight after it use the job queue example: a print queue that every program of the PC submits jobs
to. `job_queue_api` holds the API in [`examples/job_queue_api/src/lib.rs`]. `job_queue` holds the service, the ways
to serve it and its tests in [`examples/job_queue/src/lib.rs`]. The tests run every part of these pages:

```sh
cargo nextest run -p job_queue
```

## The job queue's API

The queue takes jobs, lets their owners cancel them, and tells every [[client]] what it prints. A client can also hold
the queue while it submits several jobs, and the person at the PC can pause the printer:

```rust
--8<-- "examples/job_queue_api/src/lib.rs:root"
```

A job's size is a count of pages, `Fixed<Page, One, u16, Range<1, 500>>`, with `Page` a unit of the API's own
([Numbers with units](../basic/units.md)). The [[server]] refuses a job of 0 or 501 pages before its [[handler]] runs.

## Connections and backends

A [[connection]] is one client's link to the [[server]], from its link setup until the link goes down. Each connection
gets its own [[backend]]: the struct that `ww_codegen!` implements the [[dispatcher]] on, with the [[handlers]] you write. State
that belongs to one client lives in that struct. State that all [[clients]] share lives behind an `Arc` that every
backend holds.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/host_server.svg"
<figcaption>Three clients of the job queue. Each listener hands its clients to the server, the server gives every
connection a backend of its own, and all backends share one queue.</figcaption>
</figure>

The job queue's shared state is [`job_queue::Queue`]: the jobs, whether the printer is paused, and which connections hold the
queue. Its two `Fanout`s carry news to every connection, as [Sending without being asked](service_pushing.md)
explains:

```rust
--8<-- "examples/job_queue/src/lib.rs:queue"
```

The backend, [`QueueBackend`], holds the queue and what belongs to its client. The server makes it with a factory
once the connection's link is up. It passes the factory a [`wire_weaver_server::Connection`], which describes the
connection:

```rust
--8<-- "examples/job_queue/src/backend.rs:backend"
```

| Field of `Connection` | What it holds |
|---|---|
| `id` | A number that tells the connections of one server apart. |
| `peer` | Who connected, as the transport saw it. |
| `client` | What the client says about itself: program, user, host and version. Use it in logs, never to decide. |
| `client_version` | The API version the client was built against, to see version skew. |
| `message_len_max` | The longest message either side takes, agreed in link setup. |
| `pumps` | The connection's [pumps](service_pushing.md#streams-are-pumps), for the backend to keep. |

The factory is any closure of `&Connection`. The job queue's factory gives every backend a clone of the one `Arc`:

```rust
--8<-- "examples/job_queue/src/serve.rs:make"
```

## The backend's entries

The [[connection]] calls the generated [[dispatcher]] through two traits of `wire_weaver`. The [[backend]] implements both by
forwarding to the generated functions. The second trait passes the connection's origin and serves the [[requests]] that
run side by side:

```rust
--8<-- "examples/job_queue/src/backend.rs:entries"
```

Every generated [[server]] has these functions. Without a `receiver_model`, `is_shared` says no to every request, so all
requests run alone. The job queue's `receiver_model` makes its reads shared, as [The order of
requests](service_requests.md#the-order-of-requests) explains:

```rust
--8<-- "examples/job_queue/src/backend.rs:codegen"
```

A firmware never calls the shared functions, and its image is the same size with them. A server generated with
`serve_trait` gets both implementations and every [[handler]] from a [[local trait]] instead ([Serving a
trait](serve_trait.md)).

## Who asked

`Connection::origin()` is the [[connection]]'s `CallContext`: its [[peer]] and its id. The connection passes it with every
[[request]]. A [[handler]] reads it from `cx.call()`, together with the request's own `seq`, priority, trace and the rest of
its deadline ([Errors and who asked](call_context.md#who-asked-callcontext)).

The job queue records the user who submitted each job, and lets only that user cancel it. The user comes from the
peer, which the [[transport]] fills in:

```rust
--8<-- "examples/job_queue/src/backend.rs:who"
```

```rust
--8<-- "examples/job_queue/src/backend.rs:submit"
```

A test serves one queue on two in-process [[listeners]], one for each of two users. The second user then tries to cancel
the first user's job:

```rust
--8<-- "examples/job_queue/src/tests.rs:two_users"
```

```text
--8<-- "docs/generated/job_queue/two_users.txt"
```

## Serving

`Server::serve` is a future. It accepts [[connections]], runs them and ends after a shutdown. You run it on the executor
your program already has:

```rust
--8<-- "examples/job_queue/src/serve.rs:serve"
```

`serve` takes four arguments: the description of the API for link setup, the [[listener]], the factory, and a future
that completes when the [[server]] should stop. The description comes from the generated code:

```rust
--8<-- "examples/job_queue/src/backend.rs:link"
```

The crate contains no async runtime. Time comes from a `ww_device::Clock`, the same trait a firmware implements, and
the shutdown signal is any future. All connections run inside the `serve` future, so the server needs no spawner and
accepts [[backends]] that are not `Send`. It therefore runs on a single-threaded [[event]] loop as well as on a
multi-threaded runtime: the future is `Send` whenever its parts are.

## Connections as tasks

Inside `serve`, all [[connections]] share the one thread that polls it. A [[server]] on a multi-threaded runtime can spread
them over its threads instead. `Server::accepting` takes the same arguments as `serve` and hands out each connection
as a future, which you start as a task:

```rust
--8<-- "examples/job_queue/src/serve.rs:tasks"
```

The limits and the shutdown work as in `serve`. `next` gives no connection while `connections_max` of them run, and
it returns `None` once the shutdown was asked for and every connection has ended. A connection is `Send` when the
clock, the [[listener]]'s message halves and the [[backend]] are, so the compiler checks this where you spawn.

The loop is the server's spawner. If the server spawned the connections itself, it would have to require them to be `Send`
for any listener and backend. Rust can't state that bound for the futures that traits like `MessageTx`
return. The server therefore hands the connections to the code that knows the concrete types.

## Where to go next

- [Where clients come from](service_listeners.md): [[listeners]] for [[clients]] in the same process, on TCP and on byte
  [[streams]] the program accepted.
- [Who may call](service_access.md): [[peers]], listener policies and an [[authorization hook]].
- [Sending without being asked](service_pushing.md): streams, [[observed]] [[properties]] and what a client leaves behind.
