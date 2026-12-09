---
level: advanced
---

# Who calls through a slot

A call through a slot passes two [[servers]], so two hooks check it. The front's [[authorization hook]] sees it before the front sends it on, and the [[backend]]'s hook sees it before it runs. The front is the server with the slot. Each side decides with what it knows: the front knows its [[client]], the backend knows its own items.

This page shows what each hook sees, and how the backend learns which client of the front called. [Who may call](service_access.md) explains the hook itself.

## The front's hook

The front's hook sees the whole path of a [[request]], also below the slot. The steps after the slot's `api` are the [[mounted]] API's items, with the [[effects]] its [[backend]] declares. The front takes them from the API it learned when the backend came up. It learns a slot's API before the slot's presence turns `Up`, so a hook never sees a request into an `Up` slot without them.

The media box refuses everything destructive, in its own items and in its slots alike:

```rust
--8<-- "examples/media_box/src/tv.rs:policy"
```

`Resource::mount` says that a request goes into a slot. Its `api_path` is the path of the slot's `api`, and its `api` the learned API. `Resource::payload_text` reads a mounted call's arguments by that API ([What a request carries](service_access.md#what-a-request-carries)). The front may fail to learn an API, because the backend turned [[introspection]] off or its data is longer than 4 MiB. `api` is then `None`, and so are the items. The front knows nothing of what such a request does, so `effects()` is empty.

A stricter policy refuses such a request with one more check, `resource.mount.is_some_and(|m| m.api.is_none())`. That check also refuses every request into an empty slot, with `Denied` instead of `Unavailable`.

The front trusts the backend's word on its effects. A hostile backend can misstate them, and the front's hook then judges its calls by the wrong effects. It still reaches nothing of the front's own tree, since every path it sends gets the slot's path in front.

## The backend learns who called

The [[backend]] sees a [[connection]] from the front, not from the [[client]]. To let the backend decide by the client, the [[forwarder]] names the client in each [[request]]'s context, in `RequestContext::forwarded_for`. It names the [[peer]] that the front's [[transport]] saw, `cx.call().peer`: a unix user, a key, an address, or `Unknown`. It replaces whatever the client put there. A call from the front's own process names nobody.

The backend takes that word only from a peer it trusts to forward. The home hub's socket lets in only its own user, and the box runs as that user. The home hub therefore trusts every unix peer:

```rust
--8<-- "examples/media_box/src/hub.rs:trust"
```

Then the hub's [[handlers]] and its own hook see the front's client as `cx.call().peer`, with `cx.call().forwarded` set. The connection's peer, `Connection::peer`, stays the forwarder. Without `trust_forwarders`, or from any other peer, the backend ignores the name, and the request is the forwarder's own. A trusted forwarder's request whose context doesn't decode belongs to `Unknown`, never to the forwarder.

A trusted peer may name any client for any request, so trust only the forwarder.

## The approver goes on

When the front's hook answers `Verdict::AllowFor` a [[principal]], the forwarder puts it in the request's context too, in `RequestContext::principal`. A backend that trusts the forwarder hands it to its own hook and handlers as `cx.call().principal`; any other backend ignores it, like the client's name. The principal is the one the front's hook named, never one the client sent. `tests/mounts` checks both sides in `the_fronts_principal_reaches_the_backends_hook`.

## What each side relies on

| Side | Trusts | A hostile one can |
|---|---|---|
| Front | its mount table, and the peer listening on the backend's socket | (backend) misstate the effects of its own items; it reaches nothing of the front's own tree |
| Backend | the forwarders that `trust_forwarders` admits | (trusted forwarder) name any client and any principal for any request; (any other peer) nothing: its names are ignored |

Every [[effect]] passes a slot: the front limits a [[mounted]] API's calls through its hook. Network [[peers]] are known by their address only, until peer authentication lands (`TR-24` in `FEATURES.md`).

## Where to go next

- [Clients of a slot](mount_clients.md): views of a [[mounted]] API, generated [[clients]] on a view, and walking into mounts with `ww`.
