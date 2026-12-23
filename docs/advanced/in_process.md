---
level: advanced
---

# The same API in process

An [[API trait]] usually has two sides. A [[server]] answers [[requests]] on the device, and a generated [[client]] sends
them from the host. Code written against the client can only reach the API through a [[transport]], even when the code
that answers runs in the same program.

Some APIs are worth having both ways. A library may run inside the program when it can, and in another process or on
another machine when it must. For such an API, WireWeaver generates a [[local trait]]: a plain async Rust trait with
one function per item of the API. The generated client implements it, and so does a struct of yours.

A call site written once against the trait then works with either. The local case is a direct function call: no server, no
serialization, no channel.

This page uses the door lock example in two crates. `door_lock_api` holds the API and its local trait in
[`examples/door_lock_api/src/lib.rs`]. `door_lock` holds a local implementation, the client and one call site run
against both, in [`examples/door_lock/src/lib.rs`]. Its tests run every part of this page:

```sh
cargo nextest run -p door_lock
```

!!! note "What the trait covers"
    [[Methods]], [[property]] reads and writes, [[observing]], plain [[streams]] and [[sinks]] are in the trait, at
    every nested level. They are also in [[arrays]] and [[keyed arrays]] ([Levels and arrays in
    process](in_process_levels.md)). So are counted, reliable and batched streams ([Counted and reliable
    streams](#counted-and-reliable-streams)).

## The trait, in the API crate

The door lock has a root trait with two [[methods]], a status, a [[property]], a [[stream]] of [[events]] and an [[array]] of doors:

```rust
--8<-- "examples/door_lock_api/src/lib.rs:root"
```

The [[local trait]] belongs where both sides can name it: in the [[API crate]]. The crate asks for it with `crate::` and no
`for <struct>`. The trait uses `std` types ([[owned]] strings, boxed streams), so it sits behind a feature:

```rust
--8<-- "examples/door_lock_api/src/lib.rs:local"
```

The feature turns on `std` and wire_weaver's `promise` feature (for the promise client, [below](#promises-for-an-immediate-mode-ui)),
nothing else. The trait's errors and streams come from `wire_weaver::call`, so the API crate doesn't depend on the
[[client]] runtime and its [[transports]]:

```toml
--8<-- "examples/door_lock_api/Cargo.toml:feature"
```

You pick the trait's name. The name of the `#[ww_api_root]` trait itself, `DoorLockApi`, is already taken by the trait
that rustdoc shows for the API.

## What the trait looks like

Each function has the name and the result of the [[client]]'s own call. The first argument is always the call's
context, a [`CallContext`] that says who asked; [Errors and who asked](call_context.md) explains it. For the door
lock's root, the trait `DoorLock` has these functions:

| Item in the API | Function of `DoorLock` | Its result |
|---|---|---|
| `fn unlock(code: PinCode) -> Result<(), LockError>` | `unlock(cx, code)` | `Result<(), CallError<LockError>>` |
| `fn lock()` | `lock(cx)` | `Result<(), Error>` |
| `fn status() -> Status<'i>` | `status(cx)` | `Result<StatusOwned, Error>` |
| `property!(rw auto_lock: ..)` | `read_auto_lock(cx)` and `write_auto_lock(cx, value)` | `Result<AutoLock, Error>` and `Result<(), Error>` |
| `stream!(events: LockEvent)` | `events(cx)` | `Result<ItemStream<LockEvent>, Error>` |
| `ww_impl!(door[]: DoorApi)` | `door(index)` and `door_valid_indices(cx)` | a door, see [Levels and arrays in process](in_process_levels.md) |

Four rules give these signatures:

- Arguments and results are the [[owned]] types, as on the client: `StatusOwned` for `Status<'i>`, `String` for `&str`.
- Every result is a `Result`, since a call can fail on its way. A [[method]] that returns `Result<T, E>` in the API gives
  `Result<T, CallError<E>>`, so one `?` handles both kinds of error.
- A [[stream]] is an [`ItemStream`]: a boxed stream of `Result<T, Error>` that ends when the stream closes. A stream
  whose open answers a value gives both: `fn sweep(..) -> Shot` is `Result<(Shot, ItemStream<T>), Error>`.
- Every function takes `&self`, and its future is `Send`. A generic caller can then run on any task, and a local type
  keeps its state behind a `Mutex` or in atomics.

## A local implementation

A local implementation is a plain struct. The door lock keeps its state in atomics and a `Mutex`, and sends its
[[events]] on a tokio `broadcast` channel. Each door shares the lock's `locked` flag:

```rust
--8<-- "examples/door_lock/src/lib.rs:local_struct"
```

Its functions are `async fn`s. A door implements the level's trait, `Door`, and returns the API's own error as
`CallError::Api`, exactly as a device answers it:

```rust
--8<-- "examples/door_lock/src/lib.rs:local_door"
```

A [[stream]] is any stream of `Result<T, Error>`, boxed by [`item_stream`]. The door lock turns its `broadcast` receiver
into one. A [[listener]] that falls too far behind gets `Overloaded`, the same error a [[client]] gets when a stream's queue
on the host is full:

```rust
--8<-- "examples/door_lock/src/lib.rs:events"
```

## Observing a property

A `+observe` [[property]] gets `observe_<name>(cx)` besides its read and write: `property!(rw+observe lamp: Level)`
gives `observe_lamp(cx) -> Result<ItemStream<Level>, Error>`, a stream of the value now, then of each change, until
the stream ends. A local implementation builds it from whatever tells it of a change. `tests/serve_trait` keeps a
level in a tokio `watch` channel, so a write is `send_replace` and the stream is its receiver:

```rust
--8<-- "tests/serve_trait/src/levels.rs:changes"
```

```rust
--8<-- "tests/serve_trait/src/levels.rs:observe"
```

The [[client]]'s `observe_lamp` observes the property on change and gives the values as they come. A served trait
calls `observe_lamp` when a host starts [[observing]], and sends the property's value at each item ([Serving a
trait](serve_trait.md#observing)).

## The client implements it too

The [[client]]'s `ww_codegen!` names the trait with `impl_local_trait`:

```rust
--8<-- "examples/door_lock/src/lib.rs:client"
```

Each function of the trait calls the client's generated call and awaits it. A [[stream]] becomes an `ItemStream` as it
is opened.

## One call site

The call site takes `&impl DoorLock`. It unlocks with a wrong code and then the right one, and opens the front door by its
name. It then locks the lock again and checks that the door now refuses to open:

```rust
--8<-- "examples/door_lock/src/lib.rs:visit"
```

The test runs `visit` against a local lock and against the [[client]] of a lock served in the same test, over the
in-process [[transport]]. Both give the same report:

```rust
--8<-- "examples/door_lock/src/tests.rs:both"
```

```text
--8<-- "docs/generated/door_lock/visit.txt"
```

Only the names differ, `local` and `served`, because the two locks are different structs. The served lock is a
[`LocalDoorLock`] too, behind a [[server]] whose [[handlers]] are generated from the trait ([Serving a trait](serve_trait.md)).

## Writing to a sink

A [[sink]], plain or [[credit sink]], is a function that takes the items to write as an `ItemSource<T>`: a stream the
implementation reads. A byte sink's items are `TailBytesOwned` chunks. The implementation reads until the stream ends,
and how fast it reads is the flow control. The test API's `sink!(notes: Gate)` is implemented like this:

```rust
--8<-- "tests/serve_trait/src/lib.rs:sink"
```

The caller hands over any stream with `item_source`, for example `futures_lite::stream::iter` or a channel's
receiver:

```rust
--8<-- "tests/serve_trait/src/tests.rs:sink_call"
```

When the trait is a local implementation, the call returns when the implementation returns. When it is the
[[client]], the call opens the device's sink, writes every item and closes it. A plain sink's call then returns once
its items are sent. A credit sink's call returns once the device accepted them, so it waits while the device has no
room. A trait made with `local_trait_send = false` takes a `LocalItemSource<T>` (`local_item_source`), without
`Send`.

## What the trait leaves out

Some items have no function in the trait yet, as their client handles carry more than values. The trait's rustdoc
lists the items it leaves out of each level. Use the [[client]] for them:

| Item | Why it isn't in the trait |
|---|---|
| an [[array]] of `+observe` properties | the client observes the property of every element in one table, not one element's |
| the rate, budget and `Samples` mode of an observed property | `observe_<name>` gives the value at each change, without options |

## Counted and reliable streams

A [[counted stream]] or a [[reliable stream]] numbers its units: each item has a [[stream position]] in a [[stream
session]], and a reader that saved its [[cursor]] continues from there ([Resuming a stream](lossless_resume.md)). In
the trait such a stream has two functions. `<name>` opens a new session with the stream's arguments, and
`<name>_resume(cx, cursor)` continues a session from a `wire_weaver::stream::Cursor`. Both give an `ItemStream` of
`wire_weaver::stream::Positioned` items:

| Item | What it says |
|---|---|
| `Session` | first, and again after a resume: the session, the oldest position kept, where the [[live run]] starts and where the [[backfill]] starts |
| `Item` | an item with its position, its units, its device time, its run and its value |
| `Gap` | units that won't come, and whose loss it is |
| `BackfillDone` | the backfill is over, live items follow |
| `Disconnected` | the link went down; the client resumes after a reconnect |

A local implementation keeps what it can replay, and refuses a cursor it can't serve. The change feed of
`tests/serve_trait` keeps every change, so a resume replays the changes from the cursor on as backfill, then
continues live:

```rust
--8<-- "tests/serve_trait/src/feed.rs:resume"
```

The [[client]] gives the same items from its own stream handle, and a [[server]] generated from the trait serves them
([Serving a trait](serve_trait.md#what-the-generated-handlers-do)). A batched stream is in the trait as its items:
a plain one as its values, or as `Timed` values with their time when it is timed, and a counted or reliable one as
`Positioned` items. A server generated from the trait packs them into batches
([Batched streams](serve_trait.md#batched-streams)).

## Picking at run time: trait objects

A trait with `async fn`s doesn't make a trait object. The [[local trait]] therefore comes with a companion,
`DoorLockDyn`, whose functions return boxed futures. Every implementor of `DoorLock` implements `DoorLockDyn`, and
`Box<dyn DoorLockDyn>` and `Arc<dyn DoorLockDyn>` implement `DoorLock`. A program can then pick the local lock or the
[[client]] at run time and pass either to the same call site:

```rust
--8<-- "examples/door_lock/src/lib.rs:pick"
```

The companion's functions take `self` and `cx` for the same lifetime, for example `fn lock<'a>(&'a self, cx: &'a
CallContext) -> BoxFuture<'a, Result<(), Error>>`. Bring only one of the two traits into scope where you call: with
both, `lock.unlock(..)` is ambiguous.

## Promises for an immediate mode UI

An egui panel can't await. `promise_client = "DoorLockPromises"` next to `local_trait` adds a struct over any
`Arc<dyn DoorLockDyn>`, the local lock or the [[client]], whose functions return an `im_promise::Promise` instead of a
future. The API crate turns on wire_weaver's `promise` feature for it.

```rust
--8<-- "examples/door_lock/src/tests.rs:promise_client"
```

```rust
--8<-- "examples/door_lock/src/tests.rs:promise_client_ready"
```

The call runs on the runtime, never in the frame; its answer asks the UI for a frame, and dropping the promise cancels
it. Reads, methods with `#[effect(read)]` and the key lookups of a `keyed!` array are tried again after a transient
error (unavailable, overloaded, past its deadline), property writes too; other methods are sent once. A retry sends the
arguments again, so their types are `Clone`.

A stream or a `+observe` property gives an `im_promise::Follow` of its items, a failed open being its one item. A
stream whose open answers a value, `-> T` or `-> Result<T, E>`, gives it first: `Streamed::Opened(value)`, then
`Streamed::Item(item)` for each item. Its errors are an `Error`, or a `CallError<E>` with an `E` of its own. Sinks and
mount slots stay on `inner()`, the trait object. `run(spec, |root, cx| async move { .. })` makes one promise of several
calls on the root's trait object, such as a panel's read of four lists, answered together and tried again together.

Every call carries the client's `CallContext`, the one given to `new`; `with_context` gives a copy with another. A
nested level is a sub-client from its accessor, `DoorLockPromisesDoor` for `door[]`, with the same runtime and context.
It holds the root's trait object and the indices on its way, so each try reaches the level again, and a missing element
fails the call with its error.

## The trait outside the API crate

`ww_codegen!(api_crate::Api, local_trait = "Name")` also works in any crate that depends on the [[API crate]]. Such a
trait is less useful, though. A crate can't implement a trait it doesn't own for a type it doesn't own. Only a trait generated in the API crate
can therefore be implemented both by the [[client]] and by local types in other crates.

## Where to go next

- [Errors and who asked](call_context.md): the errors of the trait, and how a local implementation decides by the
  caller.
- [Levels and arrays in process](in_process_levels.md): the doors, by index and by name.
- [Serving a trait](serve_trait.md): one implementation, served to remote [[clients]] with no [[handler]] written by hand.
