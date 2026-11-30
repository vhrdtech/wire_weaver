---
level: advanced
---

# UDP and other event loops

The [[listeners]] of [Where clients come from](service_listeners.md) run on tokio. This page adds two cases. The first is
hosts that reach the service on UDP. The second is a program whose [[event]] loop is calloop rather than tokio, such as a
Wayland compositor or a GUI. The calloop example comes from `tests/calloop_server`, which serves a small counter API.

## Hosts on UDP

`UdpListener` (feature `udp`) serves hosts on one UDP socket, a [[connection]] per host address, as a [device on
UDP](../basic/udp.md) does. [[Clients]] connect with `ClientConfig::udp_addr`, the same way they reach a device on the
network:

```rust
--8<-- "examples/job_queue/src/serve.rs:udp"
```

`PEERS`, 8 here, is how many hosts are served at once. A host gets a connection when it starts link setup, and keeps
it until its link goes down. The link goes down when the host leaves, or goes quiet for the link's [[peer]] timeout. With every slot taken, a new host
ends the connection heard from least recently and is served from its next hello. Messages longer than a [[datagram]] are
split across several, up to the [[listener]]'s longest message.

The peer of a connection is `Peer::Addr` with the host's address. An address proves nothing about who the host is:
anyone who can reach the port is served. The job queue's policy therefore lets a peer on the network only read
([Who may call](service_access.md#authorization)).

`UdpListener::stop_handle` gives a handle that stops this listener alone. The listener takes no new host, and its
connections go on until they end ([Moving to another address](#moving-to-another-address)). A receive error about one
host, such as an ICMP error of an earlier send, is skipped; an error of the socket itself ends `serve`.

Connections are `Send` when the socket is `Sync`, so they can run on any thread of a multi-threaded runtime
([Connections as tasks](pc_service.md#connections-as-tasks)). On another [[event]] loop, `UdpListener::new` takes a
`ww_device::udp::StdUdpSocket` with that loop's readiness, or any `DatagramSocket`. On calloop, `ww_calloop::bind_udp`
does it.

## On a calloop loop

A program built on [calloop](https://crates.io/crates/calloop) serves through `ww_calloop`. The crate gives the [[server]]
what comes from the loop:

- `LoopClock`: timers on the loop's timers;
- `TcpIncoming`: TCP [[clients]] for a byte-stream [[listener]];
- `bind_udp`: a `UdpListener` whose socket the loop watches.

The test sets up a loop, its executor, a WebSocket listener and a UDP listener on the same port number:

```rust
--8<-- "tests/calloop_server/src/tests.rs:loop"
```

`serve` runs on the loop's executor. [[Backends]] and what they share may hold `Rc` state of the program, since every
[[connection]] runs on the loop's thread:

```rust
--8<-- "tests/calloop_server/src/tests.rs:serve"
```

WebSocket clients (`ClientConfig::websocket_url`) and UDP clients (`udp_addr`) then reach the same API on one port
number, each connection with its client's address as the [[peer]]. The listener drops a client whose TCP stream fails its setup
on the loop, in `set_nodelay` or because the loop can't watch the stream. It goes on with the others.

## Moving to another address

A program whose address changes while it runs, for example a setting the user edits, stops the old [[listeners]] and
serves new ones beside them. Each listener has a stop handle for this, which you take before the listener goes to
`serve`, as the test above does with `tcp_stop` and `udp_stop`. A callback of the loop then stops both:

```rust
--8<-- "tests/calloop_server/src/tests.rs:stop"
```

`TcpStop::stop` closes the TCP socket at once, so the old address is free to bind again and new [[clients]] are refused.
`UdpStop::stop` makes the UDP listener take no new host. The UDP socket stays open until the last of its [[connections]]
ends, since they all send and receive through it. A new host ends none of them.

In both cases the connections the listener accepted go on, and its `serve` returns once they ended. The program binds
the new address and schedules another `serve` for it. A shutdown future, in contrast, ends every listener and every
connection of a [[server]].

## Where to go next

- [Who may call](service_access.md): [[peers]], [[listener]] policies and an [[authorization hook]].
- [Requests, limits and shutdown](service_requests.md): what runs when, and what a [[server]] holds at most.
