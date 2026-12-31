# wire_weaver_server changelog

## Unreleased

### Breaking

- `mount::MountedTraits::mount` takes the tag of the mounted API: pass `ApiTag::of_owned` of the hash its presence announces (SRV-129).
- `mount::Forwarder` refuses requests without the mounted API's tag with `MountChanged`: rebuild programs that use mount slots (SRV-129).
- `Mounts::presence` is now `backend_presence`: answer a slot's `presence` with the new `Forwarder::presence`, which counts per connection (SRV-129).
- `mount::LinkDown` has a variant `OtherApi`: add it where you match every variant (SRV-129).

### Features

- The hook sees items, effects and arguments of requests into a slot inside a mounted API (SRV-130).
- `Forwarder` answers `MountChanged` to requests built for another API, also those that waited for the link (SRV-129).
- `Forwarder` answers `MountChanged` to a commit for another load of its slot than the one there (SRV-129).
- `Forwarder` answers `MountChanged` to a commit after a link that took a write failed, to that client alone (SRV-129).
- Mount slots announce how often a backend came up, and a random hash for a backend without one (SRV-129).
- Requests rerouted from a global path into a mount slot carry the mounted API's tag (SRV-129).
- A request built for another API than its slot's is refused before the authorization hook is asked (SRV-129).
- `Server::on_end` tells the host why each connection ended (SRV-120).
- `Pumps` and `LocalPumps`: `add_reliable`, `add_reliable_batched`, `on_sideband` and `status` serve reliable streams with their window (SRV-115).
- A mount forwarder's replies carry the caller's connection in their `Route` (TR-28).
- `batch` module, `Pumps::add_batched`, `add_positioned_batched`, `Serves::batch_limits`: batched streams served from a local trait (CLT-89).
- `Server::tag`, `Connection::server`: a host tags each server; every call it serves carries the tag in `CallContext::server` (SRV-100).
- `sink` module, `ServesSinks`, `Pumps::sink`, `start_sink`: a sink session run as a pump, read as an item source (CLT-76).
- `Pumps::add_positioned`, `position` and `positioned`: counted and reliable streams served from a local trait (CLT-77).
- `Pumps::watch`, `take_changed`, `changed`: streams that mark a pump changed, for observing through a local trait (CLT-58).
- A refused request's answer carries the hook's reason, left out when too long for the client (SRV-94).
- Handlers see the principal the hook named; mounts forward it, and only trusted forwarders' principals are read (SRV-95).
- The authorization hook sees each request's payload, borrowed from the request, also below a mount slot (SRV-93).
- `local_socket::peer_of` on Windows: a named pipe's client is `Peer::Windows` with its account, no longer `Peer::Unknown` (SRV-71).
- `udp::TokioReadiness::new` watches a UDP socket for a program that serves it itself (DOC-17).
- The authorization hook sees items and effects below a mount slot, from the backend's learned API (SRV-79).
- `Server::trust_forwarders`: take a trusted forwarder's word on which client a request is from (SRV-79).
- `mount::Mounts`, `Forwarder`, `Connect`, `LocalSocket`: mount slots forward to backend processes, a link per front connection (SRV-78).
- `Forwarder`: a backend that goes ends the streams and observed levels under its slot with `Close` (SRV-78).
- `Server::mounts` reroutes global paths into mounted APIs before authorization; `Backend::cancel` gets cancels of forwarded requests (SRV-78).
- `mount::MountedTraits`: global trait paths into mounted APIs, from each backend's learned introspection; own tree first (SRV-77).
- The authorization hook sees a mount slot's `presence` as a read and its `api` as the last step (SRV-76).
- A hook may answer `Verdict::Pending`: the request waits for the answer within its deadline and cancel, other shared requests go on (SRV-72).
- The hook sees the steps of a keyed array's companion (`index_of`, `key`, `keys`), which had no items before.

### Fixes

- A waiting task is listed once, also where an optimized build has two vtables for its waker.
- `Forwarder` closes streams and levels of a lost link also when the next request finds it down first (SRV-78).
- A cancel of a request that waits for a mounted backend's link answers it `Cancelled`; such cancels piled up (SRV-78).
- A stream open that never reached a mounted backend is answered with its error alone, no `Close` before it (SRV-78).
- A long message over a slow byte stream no longer ends its connection or mount link after 10 s (SRV-120).
- An observed value longer than the link takes is dropped and counted as missed; one a busy link refuses goes later (SRV-118).
- Credit sink items and a stream's Ack, Query and Resend no longer wait behind a running call (SRV-116).
- A served reliable stream stops at its window until the client's Ack; it sent without end before (SRV-115).
- A pump's item over the client's message length is told as lost, no longer dropped in silence (SRV-115).
- A server frees a connection's memory when it ends; it was kept until the server's shutdown (SRV-114).
- An idle connection held six buffers of the message limit, 100 MB at 16 MiB; buffers now follow the messages (SRV-107).
- Connection ids come from one counter of the process, from 1: two servers no longer share ids, nor with `ConnectionId::LOCAL` (SRV-100).
- A mount slot's API is learned before its presence turns `Up`, so the hook never misses it (SRV-79).
- Takes `wire_weaver_client` without its default features: `in_process` no longer pulls in USB, so Android builds.

### Documentation

- `Resource::items` carries the items' effects (API-58).

### Breaking

- Mount links to backends take answers on Data2: update backends with the server (EVO-113).
- A hook is asked `Access::Read` of each observed property after `Access::Observe`; refusing it refuses observing (SRV-108).
- `Connection` has a `server` field: a `Connection` built by hand names it, `ServerTag::NONE` for none (SRV-100).
- A path below a slot whose API isn't learned has no items; it was the slot's `api` as last step (SRV-79).
- `mount::Forwarder::forward` takes the handler's `cx.call()`: the backend is told which client called (SRV-79).
- `Authorize`, `Denied` and `Resource` are `wire_weaver::authorize`'s, re-exported here (SRV-72): `check` returns a `Verdict` (`Result<(), Denied>` converts with `.into()`), a closure becomes a hook through `from_fn(..)`, and `Resource::items` is a slice of `Step` (name, id, index, effects, meta) instead of `(&ApiItemOwned, Option<u32>)`; `resource.api` with `item_chain(path)` still gives the items' model.

- `PumpId` names an element of a stream array too, `PumpId::indexed(id, &[index])` (CLT-58): `PumpId(n)` becomes `PumpId::new(n)`, and it is no longer `Copy`.
- The shutdown future of `serve` and `accepting` completes with a `ShutdownReason` (SRV-67): clients hear it; `pending()` becomes `pending::<()>()`.
- `MakeBackend` has `type Pumps` and `Serves` has `type Pumps`: implementors add `type Pumps = Pumps;`; `Connection` is `Connection<P = Pumps>` (SRV-73).
- `local_socket::LocalSocketListener` is now `LocalSocketIncoming`, a source for `byte_stream::listen` with `PreambleFraming`; `HANDSHAKES_MAX` moved to `byte_stream` (TR-19).
- `Listener::accept` returns `Option<Accepted>`: `None` says no more connections come, and `serve` ends once its connections ended (TR-19).

### Fixes

- `byte_stream::TcpIncoming` drops a client whose `set_nodelay` fails instead of ending `serve` (SRV-75).

### Features

- `udp::UdpListener::stop_handle` and `UdpStop`: stop one UDP listener while its connections go on (SRV-75).
- `Backend::end`: a step after the connection ended, before the backend is dropped, within `shutdown_grace` (SRV-74).
- `opened::opened`, `OpenedSender::serve` and `OpenedListener`: serve connections the program opened itself (SRV-67).
- `ShutdownReason`: a shutdown future of `DisconnectReason` tells clients that reason instead of `Shutdown` (SRV-67).
- Stream items ready at shutdown go out before the disconnect (SRV-67).
- `local_socket::peer_of`: the `Peer` of a client a program accepted on a local socket itself (SRV-67).
- `Pumps::add_ending` / `LocalPumps::add_ending`: a pump that sends one more event, the stream's `Close`, when its items end.
- `LocalPumps`, `Local` and `LocalConnection`: connections whose stream pumps take streams that are not `Send`, for single-threaded services (SRV-73).
- `Serves`: the service and pumps a `serve_trait` server forwards to (SRV-49).
- `byte_stream::is_transient` and `ACCEPT_RETRY_DELAY` are public, for sources on other event loops; `UdpListener::local_addr` works with any `StdUdpSocket` readiness (SRV-70).
- `Server::authorize` asks an `Authorize` hook before every handler, with the caller and the `Resource`; denied requests get `Denied` (SRV-46).

- Deadline and cancel (SRV-47): a request is dropped when its context's deadline runs out, queued or running, and answered `DeadlineExceeded`; a client's `Cancel` drops it and answers `Cancelled`. A request that runs alone no longer waits without a bound for slow shared ones before it. Handlers read the caller's trace and what is left of its deadline from `cx.call()`. The server says it reads contexts in link setup; its own error answers reach a client of an older model as `UserStr`.
- `udp::UdpListener` (feature `udp`): a connection per host of a datagram socket, by its address, up to `PEERS` at once; `UdpListener::bind` on tokio (feature `tokio`), `PeerAddr` (SRV-69).
- `Accept<Tx, Rx, E>`: the result of `Listener::accept`, named (TR-19).
- `byte_stream::WsFraming` (TR-19): WebSocket clients on any byte-stream source; the URL path names the service.
- Byte-stream sources: `TcpIncoming` and `stdio` (feature `tokio`), `handed_in` with `StreamSender::serve_stream(stream, peer)` for streams the program accepted (TR-19).
- `byte_stream` (TR-19): `listen` on any source of streams with its `Framing`; `StreamListener::service` serves several APIs on one source.
- `local_socket::LocalSocketListener` (SRV-12, feature `local_socket`): clients on a local socket, also one systemd passed, with their process as the peer.
- `Backend` requires `WireWeaverSharedApiBackend` (SRV-12): every request goes through an entry that takes the origin.
- Shared calls and reads (SRV-65 `receiver_model`) of a connection run side by side, up to `Limits::calls_max`; the rest runs alone behind them (SRV-12).
- `Connection::origin()` (SRV-12): handlers read the peer and the connection id from `cx.call()`.
- `Pumps`, `PumpId` and `Connection::pumps` (SRV-12): stream items sent as they come, also while calls run; `Subscription` is a `Stream`.
- `Limits::requests_max` (SRV-12): requests that run at once across all connections; one over it is answered `Overloaded` and never runs.
- New crate (SRV-12): `Server::serve` serves many connections of a `Listener`, each with its own backend, with limits and a graceful shutdown, on any async runtime.
- `Backend` (SRV-12): what a connection sends between requests, with `wait`, `next_wake` and `poll`; every backend implements it, empty by default.
- `Fanout<T>` and `Subscription<T>` (SRV-12): one sender, a queue per subscriber; a slow subscriber loses its oldest items and is told.
- `Server::accepting` and `Accepting::next` (SRV-12): each connection as a future the program spawns, for multi-threaded runtimes.
- A server that shuts down disconnects its clients with `DisconnectReason::Shutdown` (SRV-12).
