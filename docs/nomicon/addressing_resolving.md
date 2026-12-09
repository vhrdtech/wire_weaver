---
level: nomicon
---

# Who resolves a global path

A global path names a trait, and something has to find it in the device's API. Which side does it depends on whether
the device carries [[introspection]] data.

## A device with introspection

The device resolves no global path itself, the [[client]] does. The [[introspection]] data already names every trait with
its crate and version. The client finds the trait there and sends the [[request]] on the trait's absolute path. The
bytes a lookup would take on the device go to the introspection data instead, where they also carry docs.

- A client that knows the device's API sends a global call on the absolute path at once. A dynamic or generated
  client gets the API at connect, from the local cache or the device. A capture then names it by the device's API: `user.name`
  instead of `ww_user_info::UserInfo.name`.
- On a `traits_only` [[connection]] the client doesn't know it. The call goes out with its global path, and the device
  answers `TraitNotFound`, to the compact path and then to the full one. The client gets the introspection data once,
  from the local cache or else from the device. It finds the trait and sends the call again on the absolute path.
  Later calls on that connection go to the absolute path at once.
- A trait the data doesn't have is answered with `TraitNotFound`.
- A trait under an array becomes reachable this way, at index 0 (`[port, 0, ..]`), which the device's own lookup can't do.

Trait clients, `DynClient::global_attachment`, the `ww` commands and the [[hub]] work the same either way.

## A device without introspection

By default, the device resolves only `GlobalCompact` paths itself, by the traits' `ww_global` ids. Only the traits of
the [[standard library]] and the framework have such an id. A `GlobalFull` path gets `TraitNotFound`. The client then
resolves it as for a device with introspection, from the device's bundle: the device reports its API hashes, and the
client finds the bundle by them on the host ([introspection data](../api/introspection.md#api-hashes-and-the-cache)).
A host without the bundle can't reach a trait without a `ww_global` id by a global path.

With `global_paths = "full"`, the device also resolves `GlobalFull` paths, without names in its flash. It has a
`const` table of the reachable traits. Each entry holds:

- the 32-bit FNV-1a hash of the trait's crate and trait name (`ww_global::trait_hash`);
- the crate's major and minor version;
- the trait's absolute path.

It hashes the crate and trait name of a `GlobalFull` [[request]], finds the entry, and checks the version after the
hash matched. The hash takes one multiply per byte and no 64-bit arithmetic on a Cortex-M0. Two traits of one API with
the same hash are a compile error of `ww_codegen!`: rename one, or serve compact ids only. A trait under a [[resource]]
array is not in the table. `GlobalCompact` paths are served by the traits' `ww_global` ids.

## Choosing: `global_paths`

`ww_codegen!(.., global_paths = "..")` changes these defaults:

| `global_paths` | `GlobalFull`    | `GlobalCompact`   |
|----------------|-----------------|-------------------|
| `"full"`       | by hash         | by `ww_global` id |
| `"compact"`    | `TraitNotFound` | by `ww_global` id |
| `"none"`       | `TraitNotFound` | `TraitNotFound`   |

Left out, it is `"compact"` without [[introspection]] and `"none"` with it.

## What it costs

Per trait reachable this way, a [[server]] with `global_paths = "full"` spends 80 bytes at `fw-z` on a Cortex-M0+, its
level included. That is 40 bytes less than matching the names did. One with introspection carries no lookup at all, 120-156 bytes
less. [What a server costs in flash](flash_reply_paths.md#global-trait-paths-by-hash-srv-53) has the measurement.

The default `"compact"` keeps only the arms of the traits with a `ww_global` id. Portwright, built without
introspection at `opt-level = "z"` with fat LTO, reaches 25 traits by a global path, 12 of them with an id. There,
`"compact"` takes 648 bytes less flash than `"full"`: 232 bytes of code and 416 bytes of read-only data.
