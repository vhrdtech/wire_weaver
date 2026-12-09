---
level: advanced
---

# A service without `Send`

A program on one thread, such as a GUI or a calloop loop, keeps its state in `Rc` and `RefCell`. Its futures and
[[streams]] are not `Send`, so they can't implement the [[local trait]] of [The same API in process](in_process.md),
whose futures are. This page shows the trait's form without `Send`, its [[client]], and its [[server]] on
`wire_weaver_server`. The example is `tests/serve_trait`, whose `not_send` module serves such a service on one thread
and runs the same calls against it directly and through the client.

## The trait without `Send`

`local_trait_send = false` gives the trait in a form without `Send`:

```rust
--8<-- "tests/serve_trait_api/src/lib.rs:not_send"
```

What changes against the `Send` form:

| | `Send` form | `local_trait_send = false` |
|---|---|---|
| the trait | `Served: Send + Sync`, futures `+ Send` | no `Send` anywhere |
| a stream | `ItemStream<T>`, `item_stream(..)` | `LocalItemStream<T>`, `local_item_stream(..)` |
| a sink's items | `ItemSource<T>`, `item_source(..)` | `LocalItemSource<T>`, `local_item_source(..)` |
| the companion's futures | `BoxFuture<'a, T>` | `LocalBoxFuture<'a, T>` |
| shared trait object | `Arc<dyn ServedDyn>` | `Rc<dyn LocalServedDyn>` |

A local implementation then holds an `Rc` across an `.await` and builds its [[streams]] from `Rc` state:

```rust
--8<-- "tests/serve_trait/src/not_send.rs:ticks"
```

## The client

The [[client]] implements this form too, with the same flag beside `impl_local_trait`. The client is `Send` itself, and
its item [[streams]] coerce into `LocalItemStream`:

```rust
--8<-- "tests/serve_trait/src/not_send.rs:client"
```

## The server

`serve_trait` serves both forms with the same generated code. A service in an `Rc` gives its [[server]] `LocalPumps`
instead of `Pumps`, with the same `add`, `add_ending` and `remove`:

```rust
--8<-- "tests/serve_trait/src/not_send.rs:server"
```

The factory says which [[pumps]] a [[connection]] gets. A closure of `&Connection` gives `Pumps`. One of `&LocalConnection`,
wrapped in `Local`, gives `LocalPumps`. A `MakeBackend` of your own names them as its `type Pumps`.

```rust
--8<-- "tests/serve_trait/src/not_send_tests.rs:local"
```

Such connections are not `Send`. `serve` runs them on the thread that polls it, on a single-threaded executor such as
a tokio `LocalSet` or calloop's. With [`accepting`](pc_service.md#connections-as-tasks), spawn them as local tasks.

The same holds for a [[backend]] written by hand: a service with [[streams]] that aren't `Send` takes `LocalPumps` through
`Local`, whatever generated its [[handlers]].

## Where to go next

- [Mounts](mounts.md), the next page: APIs of other processes, [[mounted]] into a slot of this one at run time.
- [UDP and other event loops](service_udp_calloop.md#on-a-calloop-loop): a [[server]] on a calloop loop.
- [Who may call](service_access.md#the-same-hook-in-the-same-process): `Authorized` in front of either form.
