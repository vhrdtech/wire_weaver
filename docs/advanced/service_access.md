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

## Which listener a client came through

A service may offer one API on two sockets that mean different things: one for the person, one for agents that act
for them. Both sockets admit the same user, so the peer alone does not tell them apart. The host gives each socket's
server a tag, `Server::tag(ServerTag(n))`, and every [[request]] that server serves carries it in `cx.call().server`.
The hook decides by it, as it decides by the peer: an agent socket's calls get the agent's rights, whatever the client
says about itself. A `MakeBackend` reads the same tag in `Connection::server`.

Connection ids come from one counter of the process, so the two servers never give the same id, and per-connection
state kept by id needs no tag. A call in the same process has `ServerTag::NONE`, as does a server given no tag.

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

- `access`: `Call`, `Write`, `Read`, `Stream`, `Observe` or `Introspect`. [[Observing|observing]] is asked several times: `Observe`
  at the [[trait level]], then `Read` for each [[property]] observed. One refusal refuses the whole request, so a policy
  that refuses a read refuses observing it too.
- `place`: the path as the request names it, absolute or a trait wherever it sits (`TraitRef`).
- `path`: the path from the root, [[array]] indices included, also of a global path when the server has the API's model.
- `multi`: whether this is a [[multi request]], which reaches [[resources]] under `path`.
- `items`: a `Step` per item on the way, from the root's level down to the item. A step has the item's name, id,
  array index, [effects](../api/metadata.md) and `ww_self` metadata (`#[claim]`, `#[label]`, `#[shares]`). A
  [[property]]'s effects describe its write. A [[keyed array]]'s `index_of`, `key` and `keys` are a step after the array's
  `keyed!` item, all `read`. `items` is `None` without the model; `resource.item()` is the last step and
  `resource.effects()` its effects.
- `api`: the model, for what the steps leave out. `api.item_chain(path)` gives the items' kinds and types.
- `payload`: what the request carries to its item, see [What a request carries](#what-a-request-carries).

A hook that names what it allows and answers `Denied` to the rest denies by default, also for items added to the API
later. Without `authorize`, every request runs.

## What a request carries

`Resource::payload` holds the bytes a [[request]] carries to its item: a [[method]]'s or a [[stream]] function's
arguments (`PayloadKind::Args`), the value a [[property]] write sets (`Value`), or an item written to a sink (`Item`).
A read, an observe and a [[multi request]] carry nothing. The hook gets the bytes as the request has them, borrowed
from it. Nothing is copied or decoded while the hook doesn't ask.

`Resource::payload_text(text_bytes_max)` (feature `json` of `wire_weaver`) reads them by the API's model and gives
compact ww_json text: an object of the arguments by name, or the value written. Text longer than `text_bytes_max`
is cut at a character boundary and marked `cut`, so a question to a person or an audit line stays short. The job
queue's hook writes down what each edit carries, and refuses a payload it can't read:

```rust
--8<-- "examples/job_queue/src/tests.rs:arguments"
```

```text
--8<-- "docs/generated/job_queue/arguments.txt"
```

The text needs the model: the server's (`Server::authorize`'s second argument), or a [[mounted]] API's below a slot
(`Resource::item_model` picks it). Without one, `payload_text` answers `PayloadTextError::NoModel`. The model is
read as given, prepared as a client prepares a device's: a type of another crate needs its definition in-line, and
generic types instantiated. The job queue puts back exact_units' definitions from its API crate's `source_bundle!()`
and runs `ww_self::generics::prepare`. A [[mounted]] API's model comes as its backend sends it, unless the learner
given to `Mounts::learn_with` prepares it, as `wire_weaver_client::inline_known` does. Bytes that
don't decode as the item's type, as from a client of another version, are a `Decode` error. A hook that shows the
arguments to a person refuses then, rather than ask about a call nobody can read.

## Waiting for an answer

A hook answers a `Verdict`: `Allow`, `AllowFor` a [[principal]], `Deny`, or `Pending`, an answer that comes later. A
pending verdict is a future of another verdict, or of `Ok(())` and `Err(Denied)`. It serves a person approving an
agent's `outbound` or `destructive` call, a second factor, or a policy service. The check itself stays quick and
never blocks; what takes long is the future.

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
  A hook that asks a person therefore bounds its own future, with a timeout that answers `Denied`, and limits the
  open questions per [[peer]].

Nothing changes on the wire. The client sees a slower answer, then the result, `Denied` or `DeadlineExceeded`. A
client that may wait for a person gives that call a longer timeout.

The answer is a future rather than a "pending" answer on the wire for two reasons. A sync policy costs nothing: no
allocation and no `.await` in the [[connection]]'s loop. An approval also reuses what every request already has: its
deadline, its cancel and the connection's order. An answer "ask again later" would need a new error kind and a ticket
to retry with in every client.

## Why, and for whom

`Denied::because` gives a refusal its reason. The [[client]] reads it with `deny_reason()`, on the client's error and
on `wire_weaver::call::Error` alike, and a call in the same process gets it the same way. The reason is text the
hook writes for the caller: it says what to do next ("only reads over the network"), never what the policy holds.
The server sends at most `DENY_REASON_BYTES_MAX` (256) bytes of it, cut at a character boundary, and leaves it
out when the answer would not fit the client's message size. A client reads it as the server's text: the `Display`
of `Denied` escapes its control characters, and code that prints `deny_reason()` itself does the same.

`Verdict::AllowFor` names a [[principal]] the request runs for: an application's number for whoever approved it,
such as the person at the PC. The job queue's hook above answers its approval so, and the [[handler]] finds the
principal in `cx.call().principal`:

```rust
--8<-- "examples/job_queue/src/backend.rs:principal"
```

The test above prints each outcome under its question: the reason of the refusal, then the principal the queue was
cleared for. The peer stays who sent the request; the principal says whose decision let it run. The server keeps it
only for that request, and a [mount](mount_access.md#the-approver-goes-on) passes it on to its backend.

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
| `access` | `Call` for a method and a keyed array's `index_of`, `Read` for a property read, valid indices and a key, `Write` for a property write and each item of a [[sink]], `Stream` for a stream, `keys` and a sink's call, `Observe` then `Read` for observing a property |
| `place`, `path` | always absolute: item ids from the root, each array index after its array's id |
| `items` | one `Step` per level on the way and the item, with the effects and `ww_self` metadata of the API's model |
| `multi` | `false` |
| `api` | the model given to `Authorized::with_api`, else `None`: the steps come from constants the code generation wrote |
| `payload` | the call's arguments, the written value or a sink's item (`Value` for a plain sink's, `Item` for a credit sink's), encoded as a client would send them only when the hook asks |

The `CallContext` is the caller's. `CallContext::local()` gives `Peer::Local`, and a server forwarding to the wrapper
passes `cx.call()` with the remote [[peer]]. A server asks the hook about the same call with the same access, path and
steps and payload bytes, so one policy covers both; `tests/serve_trait` checks this in
`authorized_calls_ask_what_a_server_asks`.

- **Levels.** An accessor asks nothing. It hands out the level wrapped with the same hook. Every function of a
  nested level and of an [[array]] element is then checked, with the element's index in the path. A level of another crate
  gets its implementation from that crate's `ww_codegen!`.
- **Denied.** A denied call returns `ErrorKind::Denied` (`CallError::Denied` for a [[method]] with its own error), with
  the hook's reason in `deny_reason()`, and the implementation never runs. A verdict `AllowFor` runs the
  implementation with the principal in its `CallContext`.
- **Pending.** A pending verdict is awaited inside the call's future, before the implementation runs. Dropping the
  call withdraws the question. Nothing else bounds the wait, so a caller that wants a limit puts a timeout around the
  call.
- **Sinks.** A [[sink]]'s call asks once, as the open a server sees, and gives the implementation a source of the items
  the hook allows, each asked as a write carrying it. A denied item is dropped, as a server drops a denied write, and
  the call then returns the first denial once the implementation returned `Ok`.
- **Hooks.** The hook is any `Authorize`: a `from_fn` closure, a type of yours, or a `&`, `Box` or `Arc` of one. The
  wrapper of the `Send` trait needs a hook that is `Send + Sync`. The wrapper of the [trait without
  `Send`](serve_not_send.md) needs neither, or `Sync` when a level of another crate keeps its `Send` trait.
  `inner()` reaches the implementation unchecked.

## Where to go next

- [Locking a device](lock.md) protects a device without such a hook, by what a request does.

- [Requests, limits and shutdown](service_requests.md): the order of [[requests]], deadlines and what a [[server]] holds.
- [Serving a trait](serve_trait.md): the door lock served with every [[handler]] generated.
