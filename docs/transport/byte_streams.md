---
level: advanced
---

# Byte streams in depth

[Serial lines and other byte streams](../basic/byte_streams.md) reaches a [[server]] on a host over TCP or a
command. This page adds the listener's framing and what a [[handler]] learns about its peer.

A [[byte stream]] connects a [[client]] to a server over any reliable byte stream (TR-19). It may be a TCP
[[connection]] or the stdin and stdout of a command (`ssh host my-service --stdio`). It may also be a byte stream the
program opens itself, such as an iroh bi-stream.

The bytes are the same as on a [[local socket]]
([the bytes of a connection](../advanced/hub_tunnels.md#the-bytes-of-a-connection)). A preamble names what the client
asks for, an answer follows, then [ww_link](../advanced/link_layer.md) messages, each after its length. One listener
can serve several APIs, each a named service.

The server side is `wire_weaver_server`'s byte-stream listeners, described in
[Where clients come from](../advanced/service_listeners.md#byte-streams).

## Client side

The `byte_stream` feature of `wire_weaver_client` (the `local_socket` feature turns it on) adds these targets to
`ClientConfig`:

| Method | Connects to |
|---|---|
| `tcp("host:7700")` | a TCP server |
| `command(program, args)` | a command it starts for the connection, over the command's stdin and stdout |
| `stream(StreamOpener::new(shown, open))` | the stream that `open` returns, a futures-io `AsyncRead + AsyncWrite` |
| `service(name)` | with any of the above or `ipc_path`: the service `name` instead of the server's default API |

```rust
let client = MyClient::config(|c| c.tcp("10.0.0.7:7700").service("journal")).connect().await?;
let over_ssh = MyClient::config(|c| c.command("ssh", ["nas", "my-service", "--stdio"])).connect().await?;
```

- The [[client]] starts a command for every [[connection]] and kills it when the connection ends. The command's
  stderr goes to the client's stderr, so a [[server]]'s logs and ssh's prompts stay visible.
- `StreamOpener::new(shown, open)` takes a closure that opens a new [[byte stream]] for every connection; `shown`
  names it in errors and in the device info. Wrap tokio's byte streams with `tokio_util::compat`. Two configs are
  equal when they hold the same opener.
- In a browser page (`wasm32-unknown-unknown`) only `stream` works, with `default-features = false, features =
  ["byte_stream"]`; `tcp` and `command` answer an error there.
- The client opens the connection when it connects, so a refusal is an error at once, not a timeout. The error is
  `Error::HubRefused` with the server's status, such as `UnknownService` for a service the server doesn't have.

## Framing

Each message starts with its length, and the framing trusts the [[byte stream]]. One lost or flipped byte leaves
the reader out of sync, which ends the [[connection]]. That is right for TCP, pipes and QUIC. A lossy byte stream,
such as a UART or a radio link, needs a framing with resynchronization and a checksum. That is a [[medium]] of its
own, see [UART](uart.md).

On the [[server]], the framing is a parameter of the listener (`Framing`). `PreambleFraming` serves the
[[clients|client]] above, and `WsFraming` serves [WebSocket](websocket.md) clients on the same kind of source. Under WebSocket framing the URL's path
names the API: `/` the default one, `/journal` the service `journal`.

## Security

A [[server]] on a [[byte stream]] takes anyone who can reach the byte stream. On a [[local socket]], only the same
user can. TCP has no authentication or encryption yet (TLS is TR-20). Bind a TCP listener to a trusted network only,
or reach the server through ssh with `command`.

[[Handlers|handler]] see who connected in `cx.call().peer`. It holds the TCP address, the local socket's process, or
the peer the program passed with a byte stream it accepted itself. A host server decides who may
do what with [listener policies and an authorization hook](../advanced/service_access.md).
