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
    [[Methods]], [[property]] reads and writes and plain [[streams]] are in the trait, at every nested level. They are
    also in [[arrays]] and [[keyed arrays]] ([Levels and arrays in process](in_process_levels.md)). [[Observing]], [[sinks]] and counted, reliable or
    batched streams are not in it yet. The trait's rustdoc lists what it leaves out; use the client for those.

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

The feature turns on `std` and nothing else. The trait's errors and streams come from `wire_weaver::call`, so the
API crate doesn't depend on the [[client]] runtime and its [[transports]]:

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
- A [[stream]] is an [`ItemStream`]: a boxed stream of `Result<T, Error>` that ends when the stream closes.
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

## The trait outside the API crate

`ww_codegen!(api_crate::Api, local_trait = "Name")` also works in any crate that depends on the [[API crate]]. Such a
trait is less useful, though. A crate can't implement a trait it doesn't own for a type it doesn't own. Only a trait generated in the API crate
can therefore be implemented both by the [[client]] and by local types in other crates.

## Where to go next

- [Errors and who asked](call_context.md): the errors of the trait, and how a local implementation decides by the
  caller.
- [Levels and arrays in process](in_process_levels.md): the doors, by index and by name.
- [Serving a trait](serve_trait.md): one implementation, served to remote [[clients]] with no [[handler]] written by hand.
