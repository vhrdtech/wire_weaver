---
level: advanced
---

# Observing elements of an array

A [[trait level]] can sit under a [[resource]] [[array]]. For example, a media box has browser slots, and players that
come and go, each with its own playback state. Each element of such an array is a level of its own, with its own path, modes, budget
and updates. A host that [[observes]] player 9 gets the updates of player 9 only, however many other players other
hosts observe. This chapter shows how a host observes an element, how the device marks and ends one, and what each
element costs the device.

The chapter's API comes from the test crate `observe_arrays_api` in [`tests/observe_arrays_api/src/lib.rs`], and
its device and host from [`tests/observe_arrays/src/lib.rs`]. The API is shaped like a media box's control API:

```rust
--8<-- "tests/observe_arrays_api/src/lib.rs:api"
```

`Playback` is reached through two arrays: `browsers[n].playback` and `media.players[n].playback`. Each path is a
level of its own.

## On the host

Nothing is new on the host. An element's [[client]] has `observe(cfg)` and `observe_<name>(mode)`, as every level has
in [Observing a whole level](observe_levels.md). The test [[observes]] the titles of players 5 and 9, removes player 5,
and checks what each [[observer]] gets:

```rust
--8<-- "tests/observe_arrays/src/lib.rs:host"
```

When an element goes away, its observers receive `ObserveEvent::Ended` from `recv_event()`. The next `recv` then
fails with `StreamError::Closed`, and `configure` fails too. Observing the same index later starts anew, once the
device lists the index as valid again.

## On the device

`mark_changed_<name>` of a [[property]] under an [[array]] takes the indices on the way to its level, as its [[handlers]] get
them. Setting a player's title marks that player's `title`:

```rust
--8<-- "tests/observe_arrays/src/lib.rs:mark"
```

A host's write marks the element it wrote, as for a level that is not in an array.

When an element is removed, `element_removed_<array>(indices)` ends what hosts [[observe]] of it and of every level under
it. Removing player 5 ends `media.players[5].playback`:

```rust
--8<-- "tests/observe_arrays/src/lib.rs:removed"
```

The next `poll_properties` tells every host that observed it with a `Close` [[event]] at the level's path, and frees its
table.

## Tables per element

The device can't keep a table for every index an [[array]] might have. Instead it keeps a fixed number of element tables
per level, set with `observe_elements` in its `ww_codegen!` call:

```rust
--8<-- "tests/observe_arrays/src/lib.rs:elements"
```

That is how many elements of the level hosts may observe at the same time, whatever their indices; the array's
length doesn't matter. Without the argument, a level has 4 tables.

When an observe [[request]] comes, the device first
checks the element's indices with the array's `valid_indices` [[handler]], and refuses an invalid one with `BadIndex`.
The element then takes the table that already [[observes]] it, or a free one. With every table in use for other
elements, the request fails with `OperationNotSupported`. A request that turns everything off, or the last host
[[observer]] going away, frees the table.

Each element table counts as a level of its own in `poll_properties`, with its own budget. An update carries the
element's path, `[0, 2, 2]` for `browsers[2].playback`.

## What is not there yet

- Every sample of a `+batched` [[property]] under an [[array]] (API-64): `Samples` mode there is refused with
  `ModeNotSupported`.
- Marks through `ObserveSignal` for elements (SRV-59): mark an element's property through the [[server]].

The [[dynamic client]] reaches an element by name and index too:
`DynResource::root(bundle).child("media")?.child("players")?.index(9)?.child("playback")?.observe(..)`.

## Where to go next

- [Every sample](every_sample.md): every value a device takes, in [[batches]].
- [Arrays](../api/arrays.md): [[resource]] [[arrays]] and their valid indices.
