---
level: advanced
---

# Forwarding

A [[forwarder]] carries what crosses a slot to the [[backend]] and back, without knowing the [[mounted]] API. It needs no model of the home hub's lamp to forward `lamp.toggle()`. It rewrites the envelope of each message and copies the rest as bytes. This keeps the parent small and lets any backend be mounted.

The previous page used the host's forwarder, `Forwarder`. This page shows what it does, so that you can trust its limits or write one of your own.

## What is rewritten

A [[request]] below a slot goes to the [[backend]] at the backend's own absolute path: the slot's path is taken off. Each [[event]] of the backend comes back with the slot's path put in front. Everything else is copied as it is: seq, priority, arguments, values and [[stream]] data.

| Message | Path on the backend's side | Path on the client's side |
|---|---|---|
| request to `hub.lamp.toggle` | `[0, 0]`, the lamp's `toggle` in the hub | `[0, 1, 0, 0]`: the slot `hub`, its `api`, then the same |
| reply, write answer, error | none | none: copied as it is |
| stream item, property update, sideband | the item's path in the hub | the slot's `api` path in front |

The seqs pass through unchanged, because each [[client]] [[connection]] of the front has a backend connection of its own. There is no wire change either. The backend sees an ordinary request, and the client an ordinary event.

The rewrite lives in `ww_client_server::mount`. `MountRequest::forward_into` writes the request with the path below the slot, and a `MountPrefix` puts the slot's path in front of each event coming back. A test's [[forwarder]] shows both, with a backend that answers in the same call:

```rust
--8<-- "tests/mounts/src/device.rs:rewrite"
```

`request_at` writes any request at another absolute path, and `request_bytes_at` does the same from bytes. A message that doesn't decode or doesn't fit the buffer is a `RewriteError`.

## Checking the API

A [[client]] names the API that it built a [[request]] for, as [Which API a request is for](mounts.md#which-api-a-request-is-for) explains. The [[forwarder]] compares the name with the API that the [[mount table]] learned from the [[backend]]. When they differ, or when the request names none, it answers `MountChanged` and sends nothing on. Otherwise it takes the name off, so the backend gets an ordinary request.

The backend can be replaced before the mount table hears of it. The forwarder therefore checks the API once more when it opens a client's link to the backend, and sends no request over a link to another API.

## Forwarding in firmware

The rewrite needs no heap. A `MountPrefix` keeps the slot's path and the joined path of the last [[event]] in a path store. A host uses a `Vec` (`MountPrefix::from_vec`, no limit of its own). A firmware uses a `PathArray<N>` of at most `N` ids, in a `static` with the [[forwarder]]'s other state. Both run the same code and give the same bytes.

```rust
--8<-- "examples_mcu/mcu_qemu/src/bin/mount_prefix.rs:prefix"
```

```rust
--8<-- "examples_mcu/mcu_qemu/src/bin/mount_prefix.rs:rewrite"
```

A joined path longer than `N` is `RewriteError::PathTooLong`, never a cut path.

The cost is decoding the [[backend]]'s `Event`. The `qemu-mount-prefix` bench in `examples_mcu/mcu_qemu` measures it on a Cortex-M3 under QEMU, with the stack painted below the call. A decoded `Event` is 100 B: a `Series` in it keeps only where its columns start.

| Rewriting an observe update | `fw-z` | `fw-3` |
|---|---:|---:|
| plain: stack | 648 B | 556 B |
| plain: instructions | about 2 300 | about 1 600 |
| with three `sample_times`: stack | 3.5 KB | 2.7 KB |

The `sample_times` case adds the validation of that `Series`, most of it the series contexts of `NumericValue`'s variants. A firmware forwarder needs that stack in the task that rewrites. The numbers are instructions, not cycles.

## Global paths into a mount

A [[global trait path]] names a trait wherever it sits in a device's tree, as `GlobalFull` or `GlobalCompact`. A [[server]] knows the traits of a mounted API only from the [[backend]]'s [[introspection]] data, learned when the slot comes up. `MountedTraits` in `wire_weaver_server::mount` holds them, and the [[mount table]] fills it.

When a [[request]]'s global path reaches into a [[mounted]] API, the server rewrites it to the absolute path into the slot. The generated dispatch then routes it to the slot's [[handler]], as any other request below the slot. The order of the search is fixed:

1. The server's own tree comes first. A trait it has resolves as without mounts, and mounting a backend never moves it.
2. Then the slots, in path order: depth first, in id order, the elements of `mounts!` by index.
3. Inside a mounted API, the server finds a trait as the API's own server finds it. That is the first one depth first, never under a [[resource]] [[array]], in a compatible version of its crate.

A generated [[client]] resolves a trait of the device's own tree itself and sends the absolute path. So the server mostly rewrites global paths into mounts.

## When a backend goes

A [[backend]] process can stop at any time. The [[forwarder]] then answers each [[request]] that the backend didn't answer with `Unavailable`. Each [[stream]] opened through the slot, and each [[trait level]] [[observed]] there, gets a `Close` [[sideband]] at its path. The [[client]]'s stream ends, and its [[observers]] get `ObserveEvent::Ended`. The slot's `presence` turns `Absent`, and a new request into the slot fails with `Unavailable` at once.

The forwarder also refuses what it can't carry:

| What | Answer |
|---|---|
| a request that names another API than the backend's, or none | `MountChanged` |
| more than 64 requests waiting for the link, or 256 in flight | `Overloaded` |
| a request longer than the backend takes, or a reply longer than the front's link takes | `ResponseSerFailed` |

A client that cancels a forwarded request reaches the backend through `Backend::cancel`, as on the previous page.

## What is trusted

The front trusts its [[mount table]], which is its own configuration, and whoever listens on a [[backend]]'s socket. `LocalSocket` refuses a process of another user. The backend's messages are not trusted:

- only their envelope is decoded;
- a reply passes only under a seq sent on that link;
- each [[event]] gets the slot's path in front, so it can't reach the front's own tree;
- [[introspection]] data is capped at 4 MiB.

Who may call what through a slot is the next page, [Who calls through a slot](mount_access.md).
