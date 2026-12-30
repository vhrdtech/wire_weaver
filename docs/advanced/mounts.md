---
level: advanced
---

# Mounts

Some parts of an API are not known when the device is built. A TV box may have a home hub that runs as a process of its own. The home hub may start later, update on its own schedule, or not be installed at all. Apps may come and go while the box runs.

A [[mount slot]] is a place in an API for such a part. The parent API declares the slot, and whatever is [[mounted]] there brings its own API, version and hash.

A slot differs from a nested trait with `ww_impl!`. A nested trait's type is fixed at compile time, and the same code as its parent serves it ([Levels and arrays in process](in_process_levels.md#nested-levels)). What answers in a slot is a [[backend]], unknown until it comes up. It is another process on the same PC, or a [[mount module]] loaded into the firmware. The parent forwards every [[request]] below the slot to it, without knowing the backend's API.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/mount_tree.svg"
<figcaption>The media box serves its own volume and input. The hub slot and the app "lights" are served by the home hub, another process.</figcaption>
</figure>

The chapter uses the media box example in three crates:

- `media_box_api` holds the box's API in [`examples/media_box_api/src/lib.rs`];
- `media_hub_api` holds the home hub's API in [`examples/media_hub_api/src/lib.rs`];
- `media_box` holds the two [[servers]] and the [[clients]] in [`examples/media_box/src/hub.rs`], [`examples/media_box/src/tv.rs`] and [`examples/media_box/src/client.rs`].

Start the hub and the box, each in a terminal of its own, and leave them running while you read:

```sh
cargo run -p media_box --example media_hub
cargo run -p media_box --example media_box
```

The hub listens on a [[local socket]], `media_hub.sock` in your runtime folder. The box listens on `ws://127.0.0.1:8090/` and mounts the hub twice: at its `hub` slot and as the app `lights`.

## Declaring slots

A slot is one line of an [[API trait]], like a [[property]]. `mount!(name: api_crate)` declares one slot, and `mounts!(name)` an [[array]] of slots keyed by name. The box's root trait declares both:

```rust
--8<-- "examples/media_box_api/src/lib.rs:root"
```

The crate after the colon, `media_hub_api`, names the API a [[backend]] is expected to serve. It is a hint for tools and readers: nothing checks it on the wire, and any backend can be [[mounted]]. `mount!(hub)` without it is a slot for anything.

`mounts!(apps)` keys its slots with a `MountName`, a string of at most 64 bytes, as [`keyed!`](../api/arrays.md#keyed-arrays) keys an [[array]]. The `MountName` is the slot's [[key]]. It takes two ids: the array `apps`, and its key companion `apps_keys`, with `index_of` and `key[i]`. The [[API crate]] depends on `ww_keyed` for it.

A key companion also declares a `keys` [[stream]] that announces slots added and removed. No backend drives it from a [[mount table]] yet: `SRV-76` in `FEATURES.md` tracks it.

`#[optional]` and `#[errors(..)]` are refused on a slot. A slot is always there, only empty, and the mounted API's items have errors of their own.

## What a slot holds

Every slot is a fixed level of two items, the same for `mount!` and for each element of `mounts!`:

| Id | Item       | What it is                                                                                         |
|----|------------|----------------------------------------------------------------------------------------------------|
| 0  | `presence` | a read-only, observable `MountPresence`: `Absent`, or `Up { api, hash, wire, load }`                |
| 1  | `api`      | the root of the mounted API: a request below it goes to the backend, with the slot's path taken off |

`Up` carries the [[mounted]] API's crate and version, the hashes of its [[introspection]] data, its [[wire version]], and `load`, a counter that goes up each time the slot gets a [[backend]]. A [[client]] relearns the slot's API only when the hashes change. `Absent` means no [[backend]] answers: a [[request]] into the slot then fails with `Unavailable`.

The parent's model holds the declaration only, one `Mount` item per slot with the expected crate. Mounting another backend never changes the parent's hash. That is why `ww introspect` of the box shows its slots, but nothing of what is mounted in them:

```ww
--8<-- "docs/generated/media_box/introspect.txt"
```

An `Introspect` request at a slot's `api` asks for the mounted API's own introspection data. A client does that when the slot comes up, as [Clients of a slot](mount_clients.md) shows.

## Which API a request is for

A slot can get another [[backend]] while a [[request]] is on its way to it. The path in the request is a list of ids, and ids count from the root of the [[mounted]] API. In the new API, the same ids can name another item. A write of a brightness could then set a motor's speed.

So a [[client]] names the API that it built the request for, with the first 4 bytes of the API's hash. The slot compares them with the hash of what is mounted now, before anything runs. When they differ, the slot answers `MountChanged`, and the new backend never sees the request. The box's own items need no such name, because the box's API stays the same for the whole [[connection]].

A [[mount view]] names the API by itself, so generated clients, the [[dynamic client]], `ww`, and Python all do. The client library never sends a refused request again, because only the program knows whether it still makes sense. The call fails with `Error::MountChanged`, and the view learns the new API. A program that wants to go on waits for that, then makes the call again:

```rust
--8<-- "tests/mount_module/src/tests/replaced.rs:switch_lamp"
```

What the program holds from before the change ends or goes on as follows:

| What | The same API was mounted again | Another API is mounted now |
|---|---|---|
| a call, read, or write on its way | runs in the new backend | fails with `MountChanged`, nothing ran |
| a later one with a generated client | runs | runs when the item is the same in both APIs, else fails with `IncompatibleResource` |
| a later one with a `DynResource` | runs | fails with `MountChanged`: walk to the resource again |
| a [[stream]] or an [[observer]] | ends | ends |
| values staged for a commit | lost, the commit fails with `StagedLost` | lost, the commit fails with `StagedLost` or `MountChanged` |

[Staged values in a mount slot](staged.md#staged-values-in-a-mount-slot) explains the last row.

## Programs and devices from before 0.29.0

WireWeaver 0.29.0 added the name of the API to requests. A slot in a device built with it refuses each request that names none, because it can't tell what the request was built for. Only an `Introspect` at `api` needs no name, since that is how a client learns the API.

| Program | Device | What works |
|---|---|---|
| before 0.29.0 | 0.29.0 | The device's own items. Each request into a slot is answered `MountChanged`: build the program with 0.29.0. |
| 0.29.0 | before 0.29.0 | Everything. The device's `presence` has no `load`, so the client names no API, and a request can still reach the wrong item after a change. |

The `ww` [[hub]] between them has to know the name too. A client of 0.29.0 refuses to open a view through an older hub, so update the hub together with the programs. A device that forwards to a slot of another device needs 0.29.0 itself before the inner device gets it.

A program that builds requests by path, without a view, gets `Error::NeedsMountView` for one into a slot. Make a view of the slot, as [Clients of a slot](mount_clients.md) shows, and send the request through its `commander()`.

## The chapter

| Page | What it covers |
|---|---|
| [Serving a slot](mount_server.md) | The box's handlers, its mount table and the backend that forwards. |
| [Forwarding](forwarding.md) | What crosses a slot, how paths are rewritten, global paths and what happens when a backend goes. |
| [Who calls through a slot](mount_access.md) | The front's authorization hook below a slot, and how the backend learns who called. |
| [Clients of a slot](mount_clients.md) | Views of a mounted API, generated clients on a view, and walking into mounts with `ww`. |

[[Mount modules]] in the firmware's own process, wasm modules among them, are the next chapter, [Wasm modules](modules.md).
