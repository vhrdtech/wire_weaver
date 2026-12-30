---
level: advanced
---

# Clients of a slot

A client of the box knows the box's API, but not what is [[mounted]] in its slots. It learns a slot's API at run time, when the slot comes up, and works with it through a [[mount view]]. A generated client of the home hub's API then runs on that view as it would on a [[connection]] to the home hub itself. This page reaches the home hub's lamp through the box, first with generated [[clients]], then with the [[dynamic client]] and `ww`.

## A slot from the generated client

The generated [[client]] of the box hands out a `MountSlot` for each slot: `hub()` for the one slot, and `apps(i)` or `apps_by(&name)` for an element of the [[array]]. A slot reads its own `presence` and gives its `api_path`, the path of the [[mounted]] API's root. It also makes views.

With the home hub and the box from [Mounts](mounts.md) running, run the client:

```sh
cargo run -p media_box --example media_box_client
```

```console
--8<-- "docs/generated/media_box/client.txt"
```

The client makes a view of the `hub` slot for the hub's generated client. The hub may not be up yet, so it waits until the view has learned the hub's API. `on_mount` then gives a hub client that runs on the view:

```rust
--8<-- "examples/media_box/examples/client.rs:view"
```

From here the hub client uses the hub's own paths, and the view puts the slot's path in front of each [[request]]:

```rust
--8<-- "examples/media_box/examples/client.rs:calls"
```

The box's own items stay where they were. `media_box.read_volume()` reads the box's volume on the same [[connection]].

## Views of a mounted API

A [`MountView`] is how a [[client]] works with the API [[mounted]] at a slot. Its `commander()` is a `Commander` whose paths are in the mounted API. Each [[request]] goes out with the slot's `api` in front, and each answer, [[event]] and [[stream]] item comes back under the same path. The view holds its own facts of the mounted API, apart from the device's. They are the crate, version, hashes, [[introspection]] data, global trait paths, `const` values and [[keys]].

- `view_for(&line)` checks calls against the mounted API, as a connect checks them against a device's API. `on_mount` refuses a view made without the client's line.
- `view()` makes a view for the [[dynamic client]] and tools, with no line to check against.
- `status()` is a `watch` of the presence the view handled last. It says `Up` only once the API is learned. It doesn't change while the link is down: `Commander::connection_state` tells that.

The view follows the slot's `presence` while one of its clones lives. When a [[backend]] comes up, the view learns its API. Another hash later means another revision of the backend. The view learns it again as a reconnect learns a device's, and the view's kept streams, [[sinks]] and [[observers]] that don't hold on it end. A call that was on its way then fails with `Error::MountChanged`, and [Which API a request is for](mounts.md#which-api-a-request-is-for) shows how a program goes on.

When the link was down for a while, the view resumes its streams, sinks and observers on the first `Up`. It doesn't learn the device's own API again.

A [[global trait path]] resolves in the mounted API's introspection data. The view refuses a path it can't resolve. Sent as it is, such a path would make the device look for the trait in its own tree first.

## An empty slot

A [[request]] into a slot with no [[backend]] fails with `Unavailable`, and the box's own items still answer. A test of the example shows both:

```rust
--8<-- "examples/media_box/tests/it/main.rs:empty_slot"
```

When the home hub goes away while a [[client]] uses it, the view's `status()` turns `Absent`, and the next call fails the same way. The example's test `the_hub_goes_away` waits for exactly that.

## Walking into mounts

The [[dynamic client]] reaches a [[mounted]] item by name with `DynResource::walk_mounted(cmd, path)`. It returns the [[resource]] and the view it lives in, `DynWalked`, and `walked.cmd(cmd)` gives the commander to use the resource with. The names follow three rules:

- `hub.api.lamp.toggle` and `hub.lamp.toggle` name the same item: the slot's `api` may be left out.
- `hub.presence` stays the slot's own item, and `hub.api.presence` reaches an item of the mounted API named so.
- A name after a `mounts!` [[array]] picks a slot by name: `apps.lights.lamp` is `apps[MountName("lights")].lamp`.

`ww call`, `ww observe`, `ww stream`, `ww arm`, and `ww lifecycle` walk this way. So does [Python](../python.md#what-is-mounted-in-a-slot), one attribute at a time.

When the module in the slot is replaced between the walk and the [[request]], the command ends with exit code 1 and one line:

```console
Error: the module in `hub` was replaced while the command ran: the request for the old one did nothing
```

Run the command again: it looks up the name in the API that is mounted now.

## Where to go next

The slots so far are served by other processes. [Wasm modules](modules.md) serves a slot from code inside the firmware's own process.
