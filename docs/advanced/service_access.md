---
level: advanced
---

# Who may call

A service on the PC has [[clients]] it trusts and clients it doesn't. The job queue lets programs on the PC submit and
cancel jobs, and lets the network only look. It asks the person at the PC before anyone clears the queue. This page
shows where the [[server]] learns who called, and the two places that decide. The socket keeps out who must not
connect at all, and an [[authorization hook]] decides each [[request]].

## The peer of each listener

Who called is the [[transport]]'s word, never the [[client]]'s own. `ClientMeta` (program, user, host) is a label for logs.
The [[peer]] each [[listener]] gives its [[connections]]:

| Listener | `Peer` |
|---|---|
| local socket, Linux and macOS | `Unix { uid, gid, pid }` from `SO_PEERCRED` or `getpeereid` (no pid on macOS) |
| local socket, Windows | `Windows { sid, pid }`: the account from the token the pipe gives the server |
| stdio | `Unix` with the server's own user: whoever could start it |
| TCP, UDP | `Addr`: an address, which proves nothing |
| a stream the program accepted | the `Peer` it passes to `serve_stream`: `Key` for a key the other side proved |
| in process | `Local`, or any peer given with `with_peer` (tests) |

A [[request]] that a trusted [[mount]] [[forwarder]] sent on belongs to the forwarder's client. `Server::trust_forwarders` names
the peers whose word on that is taken, and `cx.call().forwarded` is then set ([Who calls through a slot](mount_access.md)).

The socket's own check is its [policy](service_local_socket.md#letting-in-other-users): a client the policy keeps out
never gets a connection. Everything after that is the hook's.

## Authorization

`Server::authorize` puts a hook in front of every [[handler]]. The [[server]] asks it about every request, shared or alone,
before the request starts. A request the hook denies is answered `ErrorKind::Denied`, and its handler never runs. A
request the server can't place, because it is malformed or of a kind this build doesn't know, is denied without
asking. Link setup and pings are not [[requests]], and the hook isn't asked about them.

The job queue's hook reads the [[peer]] and the item's [effects](../basic/effects.md). A caller on the network may only
read. A caller on this computer may do anything, but a destructive call waits for the person at the PC:

```rust
--8<-- "examples/job_queue/src/access.rs:hook"
```

The server gets the hook together with the API's model, which gives the hook each item's [[effects]]:

```rust
--8<-- "examples/job_queue/src/serve.rs:authorized"
```

`Resource` says what the request does and where:

- `access`: `Call`, `Write`, `Read`, `Stream`, `Observe` or `Introspect`.
- `place`: the path as the request names it, absolute or a trait wherever it sits (`TraitRef`).
- `path`: the path from the root, [[array]] indices included, also of a global path when the server has the API's model.
- `multi`: whether this is a [[multi request]], which reaches [[resources]] under `path`.
- `items`: a `Step` per item on the way, from the root's level down to the item. A step has the item's name, id,
  array index, [effects](../api/metadata.md) and `ww_self` metadata (`#[claim]`, `#[label]`, `#[shares]`). A
  [[property]]'s effects describe its write. A [[keyed array]]'s `index_of`, `key` and `keys` are a step after the array's
  `keyed!` item, all `read`. `items` is `None` without the model; `resource.item()` is the last step and
  `resource.effects()` its effects.
- `api`: the model, for what the steps leave out. `api.item_chain(path)` gives the items' kinds and types.

A hook that names what it allows and answers `Denied` to the rest denies by default, also for items added to the API
later. Without `authorize`, every request runs.

## Waiting for an answer

A hook answers a `Verdict`: `Allow`, `Deny`, or `Pending`, an answer that comes later. A pending verdict is a future
of `Ok(())` or `Err(Denied)`. It serves a person approving an agent's `outbound` or `destructive` call, a second
factor, or a policy service. The check itself stays quick and never blocks; what takes long is the future.

The job queue's hook sends a `Question` to whoever answers them, here the test, and waits for the answer. The test
refuses the first `clear` and approves the second:

```rust
--8<-- "examples/job_queue/src/tests.rs:approval"
```

```text
--8<-- "docs/generated/job_queue/approval.txt"
```

The [[server]] waits for the answer as part of the [[request]]:

- The request counts as running and holds its place in the [order](service_requests.md#the-order-of-requests). A
  pending shared call lets the other shared calls run, and a pending call that runs alone holds the requests after it.
  The test therefore reads the queue from a second [[client]] while the question is open.
- The request's [deadline and cancel](service_requests.md#deadline-and-cancel) end the wait as they end a [[handler]].
  Dropping the future withdraws the question: the job queue's `Question` sees its answer channel go away.
- An approval starts the handler, and a refusal answers `Denied`.
- A request without a deadline waits as long as the answer takes, and holds one of `Limits::requests_max` meanwhile.
  A hook that asks a person therefore bounds its own future, with a timeout that answers `Err(Denied)`, and limits the
  open questions per [[peer]].

Nothing changes on the wire. The client sees a slower answer, then the result, `Denied` or `DeadlineExceeded`. A
client that may wait for a person gives that call a longer timeout.

The answer is a future rather than a "pending" answer on the wire for two reasons. A sync policy costs nothing: no
allocation and no `.await` in the [[connection]]'s loop. An approval also reuses what every request already has: its
deadline, its cancel and the connection's order. An answer "ask again later" would need a new error kind and a ticket
to retry with in every client.

## The same hook in the same process

A call through a [[local trait]] reaches the implementation directly, so no [[server]] asks a hook.
`wire_weaver::authorize::Authorized` puts the same hook in front of a local implementation. `ww_codegen!(..,
local_trait = "..")` implements every level's trait for it, and each function asks the hook before it forwards. The
door lock of [The same API in process](in_process.md) guarded by a hook that allows only reads:

```rust
--8<-- "examples/door_lock/src/tests.rs:authorized"
```

One `Arc` of a hook can guard both the local implementation and a server: pass `reads_only` to `Server::authorize`
too. What the hook sees for a call through `Authorized`:

| `Resource` field | For a local call |
|---|---|
| `access` | `Call` for a method and a keyed array's `index_of`, `Read` for a property read, valid indices and a key, `Write` for a property write, `Stream` for a stream and `keys` |
| `place`, `path` | always absolute: item ids from the root, each array index after its array's id |
| `items` | one `Step` per level on the way and the item, with the effects and `ww_self` metadata of the API's model |
| `multi` | `false` |
| `api` | `None`: the steps come from constants the code generation wrote, no model is decoded |

The `CallContext` is the caller's. `CallContext::local()` gives `Peer::Local`, and a server forwarding to the wrapper
passes `cx.call()` with the remote [[peer]]. A server asks the hook about the same call with the same access, path and
steps, so one policy covers both; `tests/serve_trait` checks this in `authorized_calls_ask_what_a_server_asks`.

- **Levels.** An accessor asks nothing. It hands out the level wrapped with the same hook. Every function of a
  nested level and of an [[array]] element is then checked, with the element's index in the path. A level of another crate
  gets its implementation from that crate's `ww_codegen!`.
- **Denied.** A denied call returns `ErrorKind::Denied` (`CallError::Denied` for a [[method]] with its own error), and the
  implementation never runs.
- **Pending.** A pending verdict is awaited inside the call's future, before the implementation runs. Dropping the
  call withdraws the question. Nothing else bounds the wait, so a caller that wants a limit puts a timeout around the
  call.
- **Hooks.** The hook is any `Authorize`: a `from_fn` closure, a type of yours, or a `&`, `Box` or `Arc` of one. The
  wrapper of the `Send` trait needs a hook that is `Send + Sync`. The wrapper of the [trait without
  `Send`](serve_not_send.md) needs neither, or `Sync` when a level of another crate keeps its `Send` trait.
  `inner()` reaches the implementation unchecked.

## Where to go next

- [Requests, limits and shutdown](service_requests.md): the order of [[requests]], deadlines and what a [[server]] holds.
- [Serving a trait](serve_trait.md): the door lock served with every [[handler]] generated.
