---
level: advanced
---

# Where clients come from

A service of [A service on the PC](pc_service.md) gets its [[clients]] from a [[listener]]. A `Listener` yields
[[connections]], each a pair of message halves together with the [[peer]]. The halves are `ww_device::MessageTx` and
`MessageRx`, the traits every device [[medium]] implements. This page shows the listeners for clients in the same
process and on byte [[streams]]. [Programs on the same computer](service_local_socket.md) covers [[local sockets]], and [UDP
and other event loops](service_udp_calloop.md) the rest.

When a listener says that no more connections come, because it served one stream or its source closed, `serve` ends
once its connections have ended. `accepting` then gives `None`.

## Clients in the same process

`InProcessListener` (feature `in_process`) accepts [[clients]] of the same process, which connect with
`ClientConfig::in_process_path`. It exists for tests and simulators. It lets you choose the [[peer]] that every
[[connection]] reports. A test can then check what the service does for a peer it can't easily become. The job queue's
tests serve one queue to two users this way:

```rust
--8<-- "examples/job_queue/src/tests.rs:two_users"
```

The tests' `serve_as` gives each [[listener]] its peer with `InProcessListener::new(path, MESSAGE_LEN_MAX).with_peer(..)`.

## Byte streams

Every other [[transport]] is a byte stream. It may be a TCP [[connection]], a [[local socket]], the process's own stdin
and stdout, or a stream the program accepted itself. `byte_stream::listen` makes a [[listener]] from a source of such [[streams]] and a
framing. The framing says how a connection opens and how its messages are cut ([Byte
streams](../basic/byte_streams.md)). The job queue serves on TCP this way, twice, as the next section explains:

```rust
--8<-- "examples/job_queue/src/serve.rs:services"
```

| Source | Feature | Peer |
|---|---|---|
| `TcpIncoming::bind(addr)`, `TcpIncoming::new(listener)` | `tokio` | `Peer::Addr` |
| `LocalSocketIncoming::new(socket)` | `local_socket` | `Peer::Unix` with the client's process |
| `stdio()`: one client, the process's stdin and stdout | `tokio` | `Peer::Unix` of the process's own user |
| `handed_in(n)`: streams the program passes to `StreamSender::serve_stream(stream, peer)` | none | the one passed |

| Framing | Clients | What names the API |
|---|---|---|
| `PreambleFraming` | `ClientConfig::tcp`, `command`, `stream`, `ipc_path` | the preamble's target |
| `WsFraming` | `ClientConfig::websocket_url`, browsers | the URL's path |

The listener reads up to `HANDSHAKES_MAX` openings side by side, each within `OPENING_TIMEOUT` (two seconds). A
[[client]] that connects and sends nothing therefore delays nobody else. A source can be any `Stream` of `(stream,
peer)` results with futures-io streams; tokio streams are wrapped with `tokio_util::compat`. The [[peer]] comes from the
source, never from what the client says about itself.

## Several APIs on one source

`listen` returns the [[listener]] of the default API: preamble [[clients]] that ask for a device, and WebSocket clients on
`/`. `StreamListener::service(name)` makes another listener on the same source, for the clients that ask for the
service `name`: `ClientConfig::service(name)`, or the path `/name`. Each listener goes to a [[server]] of its own, with
its own link setup, version check and authorization.

In the job queue above, `admin_listener` serves the same API with a [policy](service_access.md#authorization) in
front of it. The two servers could as well serve two different APIs, each with its own `link()` and factory.

A client that asks for a service nobody serves there is refused: `Error::HubRefused` with the status
`UnknownService`, an HTTP `404` over WebSocket. When a listener holds `QUEUED_MAX` [[connections]] that its server has not
taken yet, the next client is refused as busy.

## Streams the program accepted

A program may accept its [[clients]] itself. It may want to log each one or to read an address it trusts. The stream
may also come from a library of its own, such as an iroh stream. `handed_in` makes a source of such [[streams]]. The program passes
each stream with its [[peer]] to `StreamSender::serve_stream`, and the [[listener]] on the other end serves it like any
other:

```rust
--8<-- "examples/job_queue/src/serve.rs:handed_in"
```

`serve_stream` waits while the listener holds `n` streams that it hasn't opened yet. It fails with `Gone`, giving the
stream back, once the listener is gone. The source ends when every sender is dropped, and the [[server]] ends after its
[[connections]].

## Connections the program opened

Some programs answer each [[client]]'s opening themselves, because they serve several things on one socket. Such a
program hands [[connections]] of one API to a [[server]] through `opened`. Such a connection is open already, so the server starts it with
link setup. The [ww hub](hub_sharing.md#the-hubs-api) works this way. Its preamble picks the [[hub]]'s own API or a tunnel
to a device, and only the API's connections go to the server.

`opened(16)` gives an `OpenedSender` and an `OpenedListener`. The program calls `sender.serve(tx, rx, peer)` with the
message halves of each connection, for example from `wire_weaver_client::local_socket::device::connection_medium`.
`serve` waits while the [[listener]] holds 16 connections that its server hasn't taken yet, and fails with `Closed` once
the listener is gone. The server ends after its connections once every sender is dropped.

## Where to go next

- [Programs on the same computer](service_local_socket.md): [[local sockets]], who may connect, stdio and socket
  activation.
- [UDP and other event loops](service_udp_calloop.md): hosts on UDP, and a [[server]] on a calloop loop.
