---
level: advanced
---

# Errors and who asked

A function of a [[local trait]] gets two things a plain Rust function doesn't. Its result says how the call failed in
the same words for a local struct and for a remote device. Its first argument, the call's context, says who asked and
under which terms. This page explains both with the door lock of [The same API in process](in_process.md).

## Errors

`wire_weaver::call` has the errors of the trait, the same for a local implementation and for the [[client]]. There are
two types:

- [`wire_weaver::call::Error`] is what went wrong on the way: a [`wire_weaver::call::ErrorKind`] and an optional
  cause. The kinds are `Unimplemented`, `Denied`, `Unavailable`, `DeadlineExceeded`, `Cancelled`, `Overloaded`,
  `BadIndex`, `MessageTooBig` and `Internal`. `error.kind()` reads the kind. `Error::denied("why")` and
  `ErrorKind::Overloaded.into()` make an error.
- [`wire_weaver::call::CallError`] is the error of a [[method]] with an error type of its own. `CallError::Api(e)` is
  the API's `Err(e)`, and the other variants carry the kinds above with their cause. `?` turns an `Error` into a
  `CallError<E>`, and `into_api()` gives the API's error or the `Error` back.

`MessageTooBig` names which message was too long, its length and the link's limit ([Large
messages](../api/large_messages.md#over-the-limit)).

On the client, `wire_weaver_client::Error` converts into these, and keeps the client's error as the cause. A timeout
becomes `DeadlineExceeded`, a lost link `Unavailable`, and an item the device doesn't have `Unimplemented`. A caller
matches on the kind and writes the cause to its log.

The door lock's `try_unlock` shows the usual shape. It acts on the API's own error and on `Unavailable`, and passes
every other error up:

```rust
--8<-- "examples/door_lock/src/lib.rs:match"
```

## Who asked: `CallContext`

[`CallContext`] is one small `Copy` value per call. It works without `std` and without an allocator, and it holds:

| Field        | What it is                                                                                        |
|--------------|---------------------------------------------------------------------------------------------------|
| `seq`        | the request's sequence number, 0 for a call in the same process                                   |
| `priority`   | how soon the call should be served, `Priority::NORMAL` unless set                                 |
| `peer`       | who asked, as the transport saw it: `Local`, `Unix { uid, gid, pid }`, `Key`, `Addr` or `Unknown` |
| `trace`      | the caller's trace context, if it sent one                                                        |
| `deadline`   | what is left of the caller's time budget, `Option<Millis<u32>>`                                   |
| `connection` | the connection the call came on, to tell the callers of one server apart                          |

A caller in the same process passes `CallContext::local()`: the [[peer]] is `Local`, and there is no deadline and no
trace. A caller with other terms changes a copy. The door lock's `lock_now` asks for an urgent call that gives up
after 200 ms:

```rust
--8<-- "examples/door_lock/src/lib.rs:urgent"
```

The [[client]]'s implementation of the trait sends the [[request]] with the context's priority and uses its deadline as the
call's timeout. The trace and the deadline travel with the request, so the [[server]] on the other side sees them too.

## Deciding by the caller

The [[peer]] comes from the [[transport]] only, never from what the caller says about itself. A local implementation can
therefore decide by it. The door lock refuses to unlock for a caller that came over the network:

```rust
--8<-- "examples/door_lock/src/lib.rs:unlock"
```

The same rule holds when the lock is served. A [[server]] fills the context from the [[request]] and its transport, and the
[[handlers]] generated from the trait pass it on unchanged ([Serving a trait](serve_trait.md)). A remote [[client]] on an IP
address then gets `Denied`, and a program in the same process unlocks as before.

A policy that covers many functions, or that needs a person's approval, doesn't belong in every function. It is an
[[authorization hook]] in front of the implementation ([Who may call](service_access.md)).

## Where to go next

- [Levels and arrays in process](in_process_levels.md): the doors, by index and by name.
- [A service on the PC](pc_service.md): where the [[peer]] of a remote call comes from.
