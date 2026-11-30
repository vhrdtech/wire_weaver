---
level: advanced
---

# UDP in depth

[UDP](../basic/udp.md) serves the thermometer over UDP and says what a lost [[datagram]] costs. This page adds
several hosts on one port, the simulated and lossy UDP of the tests, and the details of the device side.

UDP connects the host to a device on a network with low overhead and no [[connection]] state. It suits devices that
send a lot of telemetry. For them, a lost [[stream]] [[event]] now and then is better than a stall while TCP
retransmits.

## Host side

Enable the `udp` feature of `wire_weaver_client` and select the device by address:

```rust
let blinky = Blinky::config(|c| c.udp_addr("192.168.1.10:9000"))
    .connect()
    .await?;
```

The [[client]] resolves a host name when connecting (`my-device.local:9000`) and uses the first address. IPv6 works too
(`[fe80::1%2]:9000`).

Everything above the [[medium]] is the same as with [USB](usb.md) or [WebSocket](websocket.md):
[link setup](../advanced/link_layer.md), the version check, [[introspection]], pings, timeouts and
[[streams|stream]]. There is no discovery, so device filters, such as the serial number, don't apply before
connecting.

The host socket is connected to the device address, so the operating system drops [[datagrams|datagram]] from anyone
else. If nothing listens on the device port, the ICMP error fails the [[connection]] right away on Linux and macOS.
It doesn't wait for the link setup retries.

## Device side

The `udp` feature of `ww_device` is the device end. `ww_device::udp::UdpSink` / `UdpSource` send and receive
[[datagrams|datagram]] on any `DatagramSocket`, which receives from anyone and sends to an address. `FramedTx` /
`FramedRx` do the framing on top, as over USB. They run the same [[server]] loop
([how the device runs a session](../advanced/link_sessions.md#how-the-device-runs-a-session)). The `embassy-net`
feature adds `EmbassyNetUdpSocket` on an `embassy-net` UDP socket, and `udp_server()` puts it all together:

```rust
let socket = UdpSocket::new(stack, rx_meta, rx_buf, tx_meta, tx_buf);
let socket = EmbassyNetUdpSocket::bind(socket, 9000).unwrap();
let conn = UDP_CONNECTION.init(UdpConnection::new(socket));
let mut server = udp_server(link_config, &*conn, 0, EmbassyClock, UDP_BUFFERS.init(UdpBuffers::new()));
server.run(&mut state).await;
```

### Several hosts on one port

UDP itself has no [[connections|connection]], so the device tells hosts (peers) apart by their address. It serves
each host from a slot of a `UdpPeers<Socket, PEERS>`: one socket for up to `PEERS` hosts, a number chosen at build
time. `UdpConnection` is the table for one host. Each slot has its own `UdpSink` / `UdpSource`, a [[framer]] for
each direction and a [[server]]. Each host therefore has a link of its own, with its own pings, peer timeout and `LinkEvent`s.

The slots are handed out by these rules:

- A host gets a slot when it starts link setup. Its [[datagram]] then has a `Nop` first, or is the
  [frozen hello](../advanced/link_sessions.md#the-hello), which the host sends alone before anything else.
- If the slot's server served another host, it reports `LinkEvent::Down(DownReason::Transport)` and starts over. It
  then handles the datagram that started the new link, so the new host connects without waiting for a retry.
- The device drops datagrams from a host without a slot.
- With every slot taken, the host heard from least recently gives its slot up. A host that is gone stops pinging, so
  it is the first to go. With one slot, any host that starts link setup takes it over, as if another process opened
  a USB device.

A firmware runs one server per slot for good and waits on all of their `wait()`s in one `select`. It passes the same
state to every `handle()`, as with [several media](../advanced/link_sessions.md#how-the-device-runs-a-session):

```rust
static PEERS: StaticCell<UdpPeers<EmbassyNetUdpSocket<'static>, 2>> = StaticCell::new();
let peers = &*PEERS.init(UdpPeers::new(socket));
let mut a = udp_server(link_config.clone(), peers, 0, EmbassyClock, BUFFERS_A.init(UdpBuffers::new()));
let mut b = udp_server(link_config, peers, 1, EmbassyClock, BUFFERS_B.init(UdpBuffers::new()));
loop {
    match select(a.wait(), b.wait()).await {
        Either::First(ready) => _ = a.handle(ready, &mut state).await,
        Either::Second(ready) => _ = b.handle(ready, &mut state).await,
    }
}
```

In a table of several slots, a slot served for good is up from the start. Its server reports the [[medium]] up
before any host is heard, and serves the first host whose datagrams reach it. (`UdpConnection` waits for its first
host.) A host that starts link setup waits in its slot until that slot's server takes it. Hosts that connect at the
same time therefore don't push each other out.

A program on a computer instead takes a connection per host, with its own state, as a WebSocket server accepts
[[clients|client]]. `wire_weaver_server`'s `UdpListener` (feature `udp`) does it all; see
[Hosts on UDP](../advanced/service_udp_calloop.md#hosts-on-udp).

To do it by hand, call `peers.accept(&mut buf)`,
which hands out the slot of each new host and its address. The program makes that slot's server and drops it when its
link goes down, which frees the slot. With every slot taken, a new host ends the connection heard from least
recently. It gets the slot from its next hello, once the program dropped that connection.

On a computer the table is a `LockedUdpPeers` (feature `std`). A mutex, held only between awaits, makes it `Sync`, so
connections run on any thread of a multi-threaded runtime. `OwnedFramedTx::owned` and `OwnedFramedRx::owned` are
framers that own their buffers. A connection then holds no borrow of the program's memory, and the program can spawn
it as a task:

```rust
let peers = Arc::new(LockedUdpPeers::<_, 8>::new(socket));
let mut buf = Box::new([0u8; UDP_MAX_DATAGRAM_LEN]); // received into while no connection does
loop {
    let (slot, from) = peers.accept(&mut buf).await?;
    // the source first: it holds the slot, and adopts the host when its server starts
    let rx = OwnedFramedRx::owned(UdpSource::new(peers.clone(), slot), MAX_MESSAGE_LEN);
    let tx = OwnedFramedTx::owned(UdpSink::new(peers.clone(), slot), UDP_MAX_DATAGRAM_LEN);
    tokio::spawn(serve(tx, rx, from)); // a server on them until LinkEvent::Down
}
```

The `std` feature adds `StdUdpSocket` for such a program: a `DatagramSocket` on Rust's `std::net::UdpSocket`, on
any [[event loop]]. The socket is nonblocking. The event loop says when it is readable through `Readiness` (calloop's
`Async`, tokio's `readable()`, `async-io`), usually on a clone of the socket (`UdpSocket::try_clone`). Sends never
wait: the socket drops a datagram the kernel has no room for, as the network may drop it.

```rust
struct Calloop(RefCell<calloop::io::Async<'static, UdpSocket>>);

impl Readiness for Calloop {
    async fn readable(&self) -> io::Result<()> {
        self.0.borrow_mut().readable().await
    }
}

let socket = UdpSocket::bind("0.0.0.0:7591")?;
let watched = Calloop(RefCell::new(handle.adapt_io(socket.try_clone()?)?));
let peers = Rc::new(UdpPeers::<_, 8>::new(StdUdpSocket::new(socket, watched)?));
```

One slot at a time reads the socket. With one slot, it receives straight into its framer. With several, the slot
that waits receives into its own framer too. A datagram for another slot goes into the table's shared buffer, and
that slot copies it out. Until it does, the table receives nothing more.

A server that doesn't wait therefore holds
up the others, but no datagram is lost to it.

A host waiting for `accept()` holds up nobody. `wire_weaver_client/src/udp.rs` serves two hosts both ways in its
tests, and `tests/host_server` many hosts on one port.

There is no authentication: anyone who can reach the port can take a slot. Put the device on a trusted network, or
use a medium with access control.

- No allocation: `UdpBuffers<MAX_MESSAGE_LEN>` holds a slot's reassembly, tx datagram and scratch buffers
  (`3 * MAX_MESSAGE_LEN + 2 * UDP_MAX_DATAGRAM_LEN` bytes). A table of several slots adds one datagram buffer
  (`UDP_MAX_DATAGRAM_LEN`) and about 60 bytes per slot.
- Device datagrams are `UDP_MAX_DATAGRAM_LEN` at most too. The socket's own buffers must fit at least one such
  datagram each way.
- `server.wait()` is cancel-safe, so a `select` can wait on it together with anything else.
- `EmbassyNetUdpSocket` gives up on a send after 1 s (`set_send_timeout`), for example when the network interface is
  down. The link then goes down instead of blocking the event loop.
- `UdpPeers` and `UdpConnection` are not `Send` (no lock, one executor), as with the other `embassy` based media. On
  `tokio`, run them on a `LocalSet`, or use `LockedUdpPeers`. `wire_weaver_client/src/udp.rs` has a device on
  `tokio::net::UdpSocket` in its tests.

## Simulated UDP in tests

`wire_weaver_client::in_process::udp_device(path)` registers a device that speaks UDP [[datagrams|datagram]]
without the kernel (TR-21). The host connects with `ClientConfig::in_process_path(path)` and packs messages exactly as
the `udp` [[transport]] does. It writes a [[frame]] counter and a CRC-32 on every message, in datagrams of at most
`UDP_MAX_DATAGRAM_LEN`. The device serves the returned `UdpPort` with `UdpConnection`, `UdpSink` and `UdpSource`
(slot 0), as it would a real socket. Every [[connection]] is a new host address, so a reconnect is a peer takeover,
as over UDP.

A test on tokio's paused clock (`start_paused`) can't use a real socket. The runtime can't see a datagram that is
still in the kernel, so the clock can jump past it. On the simulated socket, a datagram is in the device's queue as
soon as the host sends it. The paused clock then drives both ends' accumulation windows and the host's link setup
retries exactly. Which messages share a datagram, and every frame counter after that, is then the same on every run,
however loaded the machine is.

ww_stdlib's `tests/dfu_scenarios` pins its UDP transcripts this way (`1S-APP-BULK`, `2C-APP-BULK`). It keeps one run
of the same scenario over real sockets, which checks that the update gets through. WebSocket has the same; see
[Simulated WebSocket in tests](websocket.md#simulated-websocket-in-tests).

For loss and reordering, `tests_common::start_device_async_udp` serves a test [[server]] on the simulated socket.
Every datagram from the host goes through an `Impair`, a closure that gives each datagram its `Fate` (TEST-19):
`Deliver`, `Drop`, or `Delay(n)`, delivered after `n` later ones. `tests/totals` drops every 4th datagram and holds
every 7th back behind 3 others. It also shows what the frame counter lets through when one is held back behind 12.

`examples_mcu/rp2` has a complete example, `ww_udp_ncm`. The board shows up on the host as a USB CDC-NCM Ethernet
adapter. It runs `embassy-net` with a static address and a small DHCP server that sets up the host's side. It serves
the blinky API at `192.168.7.1:9000`. Run it with `just run rp2 ww_udp_ncm` from `examples_mcu/rp2`,
then blink from the host with `cargo run -p blinky --features udp --example blinky_udp`.

## Reliability

Neither side retransmits anything:

- A lost [[request]], or its reply, times out, as a request to a busy device would.
- A lost [[stream]] [[event]] is gone.
- Every [[datagram]] starts with a [[frame]] counter. The receiver drops a duplicated datagram, one that comes after
  a later one, and one from the previous session. It counts a skipped counter value as lost (the
  [link tap](../advanced/tap.md)'s statistics).
- The counter has 4 bits. A datagram held back by more than 8 later ones therefore passes as new (TR-33). The
  receiver then drops up to 8 datagrams after it as late.
- The [[framer]] drops a message split across datagrams if any piece of it is lost. It detects the loss from the
  frame counter, the remaining length and the CRC, and continues with the next message.
- Every message carries a CRC-32, so the receiver drops a datagram corrupted on the way instead of decoding wrong
  values. The UDP checksum alone is a 16-bit sum, and optional over IPv4.
- Link setup survives losses: the host repeats the hello.
- If the device goes away silently, the peer timeout ends the session.

Keep messages that must not be lost small enough to fit in one datagram, or use [WebSocket](websocket.md) if the
device can run TCP. Send changes that add up (a pointer, a scroll wheel) as [[running totals]]
([chapter](../advanced/totals.md)): a lost write then loses nothing.

## Wire format

Each [[datagram]] is one [[frame]] of the [[framer]] ([ww_framer](../advanced/framer.md)), with
`ww_link::UdpFraming`. It has three parts:

1. A one-byte [[frame prefix]] (`UdpPrefix`, `SeqPrefix`): the frame counter mod 16 and the session epoch mod 4
   ([frame prefix](../advanced/framer.md#frame-prefix)).
2. The messages, each with a `UdpHead` (`U2Head`) [[message head]] and a `UdpChecksum` after it. The checksum is a
   CRC-32/ISO-HDLC (the CRC-32 of zip and Ethernet, `ww_crc`'s `CRC32_ISO_HDLC`). It covers the frame prefix, the
   message head and the message.
3. `UdpTail`, which is empty.

As over USB, small messages that the [[event loop]] collected share a datagram, and the framer splits big ones across
several. [The framer on the wire](../nomicon/framer_prefix.md#a-crc-32-on-every-message) shows the bytes. The hello is
the one datagram outside the framer: it has no frame prefix, has its own CRC, and doesn't count
([the frozen hello](../advanced/link_sessions.md#the-hello)).

The device starts a new session of its framer on every hello, and the epoch goes up. The host drops everything before
the device's hello with its [[setup token]] ([setup token](../advanced/link_sessions.md#setup-token)). A datagram
starts link setup, and takes the device over from another host, only when its CRC is good.

The host sends datagrams of at most 1452 bytes (`ww_link::UDP_MAX_DATAGRAM_LEN`). That is the Ethernet MTU minus the IPv6
and UDP headers, so that nothing is fragmented over IPv4 or IPv6. The device must be able to receive datagrams of
this size. The host accepts datagrams of any size, so the device picks its own frame size.
