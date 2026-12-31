---
level: advanced
---

# Serving a slot

A [[server]] with slots does three things beyond its own items. It keeps a [[mount table]]: which [[backend]] serves which slot, and whether that backend is up. It answers each slot's `presence` from that table. It also forwards every [[request]] below a slot to the backend, and sends the backend's answers back to the [[client]]. This page builds the media box server that does all three, on the host server of [A service on the PC](pc_service.md).

The box runs as one process with a [[connection]] per client. The mount table is shared by every connection, so the box learns each backend once. Each connection has its own links to the backends, so the seq numbers of one client never meet another's.

## The handlers

`ww api scaffold` prints the [[handlers]] of a slot, as it does for every other item. For `mount!(hub)` there are two: a getter of `presence`, and `hub_request`, which receives every [[request]] below the slot's `api`. The box answers both from its [[mount table]] and its [[forwarder]]:

```rust
--8<-- "examples/media_box/src/tv.rs:hub"
```

- `presence` is always a getter, whatever the `property_model`. It is observable, and the box calls `mark_changed_hub_presence()` when a [[backend]] comes or goes.
- `hub_request` gets a `MountRequest`: the request as it arrived, and `path`, the part below `api`. The forwarder sends it on and returns `MountAnswer::Forwarded`. The backend's reply then reaches the [[client]] under the request's own seq.
- `MountAnswer::Replied` hands back a reply the backend gave at once, a whole [[event]]: it goes out as the request's own reply, so it needs no room in the server's `event_scratch`, unless a long [[request]] by a global path left too little of `scratch`. A [[mount module]] slot answers this way.
- `MountAnswer::Unavailable` answers the request at once with `ErrorKind::Unavailable`, the answer a client sees from an empty slot.
- A request in a [[multi request]] below a slot is refused with `OperationNotSupported` before the handler runs.

The elements of `mounts!(apps)` take an `index_chain`, like any [[array]]. The array adds the handlers of its [[key]] companion: the valid indices, `apps_index_of` to find a slot by name, and `get_apps_key` for a slot's name.

```rust
--8<-- "examples/media_box/src/tv.rs:apps"
```

The generated `api_impl::HUB_API_PATH` is the path of the slot's `api`, `[0, 1]` for the box. `api_impl::apps_api_path(index_chain)` gives the same for an element of `apps`. The mount table keys its slots by these paths.

## The mount table

The table is `Mounts` from `wire_weaver_server::mount`. It starts from the box's own model, and `mount` adds a slot with the way to its [[backend]], here a [[local socket]]. `run` then keeps a control link to each backend:

```rust
--8<-- "examples/media_box/src/tv.rs:table"
```

When a backend comes up, `run` learns its [[introspection]] data, and the slot's `presence` turns `Up` with the backend's API, version and hash. When it goes, `presence` turns `Absent`, and the link is tried again after `MountOptions::retry_after`. `unmount` takes a slot out of the table.

`LocalSocket` reaches a backend on a Unix socket or a Windows named pipe of the same user, on tokio. `Connect` is the trait behind it, so a calloop loop uses `ww_calloop`'s `UnixConnector` instead. The table itself needs no tokio and runs on any executor.

## One connection

Each [[client]] [[connection]] gets its own [[backend]]: a `MediaBox` with a `Forwarder`. The [[forwarder]] opens that connection's own link to each backend it uses. The slot's `presence` handler asks the forwarder too, because its count of loads can differ between connections ([Staged values in a mount slot](staged.md#staged-values-in-a-mount-slot)).

```rust
--8<-- "examples/media_box/src/tv.rs:state"
```

`Server::mounts(routes)` gives the [[server]] the table's routes. A [[request]] whose [[global trait path]] reaches into a [[mounted]] API is then rewritten to the slot's path as it arrives. The rewrite comes before the [[authorization hook]] sees the request ([Forwarding](forwarding.md#global-paths-into-a-mount) explains global paths):

```rust
--8<-- "examples/media_box/src/tv.rs:connection"
```

The box serves its generated code through the entries a host server needs, as [A service on the PC](pc_service.md) shows. The example writes them once in `media_box::host_entries!`, because both of its servers need the same ones.

## What the backend does between requests

A [[request]] is not the only time a slot needs the box. The [[backend]] may send an [[event]] on its own, a [[stream]] item or an [[observed]] update, and the slot's presence may change. The [[connection]]'s `Backend` says when it wants a turn, and the [[forwarder]] plugs into it:

```rust
--8<-- "examples/media_box/src/tv.rs:backend"
```

- `wait` completes when the forwarder has something from a backend, or when another connection changed the box's own settings.
- `next_wake` is the earliest of the forwarder's timers and the box's observed [[properties]].
- `poll` sends the backends' replies and events with the slot's path in front, and returns the `MountEvent`s: a slot [[mounted]], its presence changed, or unmounted. The box marks the slot's `presence` changed for each, and `poll_properties` sends the updates to observing [[clients]].
- `cancel` passes a client's cancel on to the backend, and `end` closes the connection's links.

Leave out `poll_properties`, and a client that observes a slot's `presence` never hears that the backend went away.

## The backend process

The home hub is an ordinary host [[server]] with no slot of its own. Nothing in it knows that it is [[mounted]]. It sees the box as one more [[client]], and each of the box's client [[connections]] as a connection of its own. Its [[handlers]] are the same as on any server:

```rust
--8<-- "examples/media_box/src/hub.rs:handlers"
```

The box needs only the path of the hub's socket. The `media_box` program mounts it twice, at the `hub` slot and as the app `lights`:

```rust
--8<-- "examples/media_box/examples/media_box.rs:config"
```

A slot holds what the [[backend]] serves, whatever that is. The two slots above serve the same hub, and a client finds the lamp at `hub.lamp` and at `apps["lights"].lamp`.

## Where to go next

- [Forwarding](forwarding.md): what crosses a slot, how paths are rewritten, and what happens when a [[backend]] goes.
