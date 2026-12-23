---
level: advanced
---

# WebSocket in depth

[WebSocket](../basic/websocket.md) serves the thermometer over WebSocket, connects to it, and finds devices on the
local network. This page adds the device side on a board, both announcing responders, simulated WebSocket for tests
and the [[wire format]] of the messages.

WebSocket connects the host to a device on a network. The device may be a Linux board or a simulator, in another
process or on another machine. It may also be a gateway in front of devices on other media.

## Host side

Enable the `ws` feature of `wire_weaver_client` and select the device by URL:

```rust
let blinky = Blinky::config(|c| c.websocket_url("ws://192.168.1.10:8080/ww"))
    .connect()
    .await?;
```

Everything above the [[medium]] is the same as with [USB](usb.md) or [RTT](rtt.md): [link setup](../advanced/link_layer.md),
the version check, [[introspection]], pings, timeouts and [[streams|stream]]. The [[client]] takes a URL and doesn't
browse for announced [[servers|server]] ([Announcing on the LAN](#announcing-on-the-lan)) yet. Device filters, such as
the serial number, therefore don't apply before connecting. The client supports only plain `ws://`, no `wss://`.

`websocket_urls([..])` gives several URLs, which the client opens at once; the first to answer wins (CLT-80).
`connect_keep_trying()` makes a client that connects when the device comes up, and again whenever the link goes
([keep-trying connections](keep_trying.md)).

### From a browser page

The same feature works on `wasm32-unknown-unknown`, over the page's own `WebSocket`:

```toml
wire_weaver_client = { version = "0.19", default-features = false, features = ["ws"] }
```

A page has one thread, so use `connect().await`; `connect_blocking()` answers an error there. The browser limits the
rest:

- A page loaded over `https://` may not open `ws://` to most addresses. Serve the page over `http://`.
- The browser doesn't tell a page why a connection was refused. A device that serves one client at a time and has one
  already looks the same as one that is switched off.
- The browser slows the timers of a hidden tab down to about one tick a second. Received messages still arrive.

## Device side

The `ws` feature of `ww_device` is the device end. `ww_device::ws::WsTx` / `WsRx` implement `MessageTx` /
`MessageRx` with the [[wire format]] described [below](#wire-format). They work on top of any TCP-like `ws::Socket`,
which accepts one [[client]] at a time, reads and writes. They run the same [[server]] loop as over USB
([how the device runs a session](../advanced/link_sessions.md#how-the-device-runs-a-session)). The `embassy-net`
feature adds `EmbassyNetSocket` on an `embassy-net` TCP socket, and `ws_server()` puts it all together:

```rust
let mut socket = TcpSocket::new(stack, rx_buf, tx_buf);
socket.set_timeout(Some(Duration::from_secs(5)));
socket.set_keep_alive(Some(Duration::from_secs(2)));
let conn = WS_CONNECTION.init(WsConnection::new(EmbassyNetSocket::new(socket, 8080)));
let mut server = ws_server(link_config, conn, EmbassyClock, WS_BUFFERS.init(WsBuffers::new()));
server.run(&mut state).await;
```

- No allocation and no extra copies: the device receives and unmasks [[frames|frame]] in place. It collects replies
  in the transmit buffer until the [[event loop]] flushes. `WsBuffers<MAX_MESSAGE_LEN>` holds all of it. The
  client's HTTP upgrade [[request]] must fit into the receive buffer too (a few hundred bytes).
- `wait_message()` and `wait_connected()` are cancel-safe: `WsRx` keeps the handshake and partly received frames. A
  `select` can therefore wait on `server.wait()` together with anything else.
- The handshake and frame headers come from the sans-IO parts of `edge-http` and `edge-ws`. The device accepts any
  request path, and answers a plain HTTP request with `400 Bad Request`.
- The device takes only unfragmented binary messages. It ignores Ping and Pong, and drops the
  [[connection]] on Text, fragmented messages and Close. When the link goes down (a ping timeout, for example), the
  device drops the client and accepts the next one.
- `EmbassyNetSocket` disables Nagle's algorithm on each accepted connection, for the same reason as on the host
  ([Wire format](#wire-format)). Set a timeout on the socket, so that writes fail to a host that went away without
  closing the connection.

On a PC, the `futures-io` feature (needs `std`) adds `IoSocket`. It is a `ws::Socket` whose clients come from any
futures-io source, such as a tokio TCP listener's connections wrapped with `tokio_util::compat`
(`examples/blinky/examples/ws_device.rs`):

```rust
let incoming = Box::pin(futures_util::stream::unfold(listener, |listener| async move {
    let (stream, _) = listener.accept().await.ok()?;
    Some((stream.compat(), listener))
}));
let conn = WsConnection::new(IoSocket::new(incoming));
```

For a server on a PC with many clients at once and several APIs on one port, use `wire_weaver_server` with
`WsFraming` ([byte streams](byte_streams.md)).

`examples_mcu/rp2` has a complete example, `ww_ws_ncm`. The board shows up on the host as a USB CDC-NCM Ethernet
adapter. It runs `embassy-net` with a static address and a small DHCP server (`edge-dhcp`) that sets up the host's
side. It serves the blinky API at `ws://192.168.7.1:8080/ww`. Run it with `just run rp2 ww_ws_ncm` from
`examples_mcu/rp2`, then blink from the host with `cargo run -p blinky --example blinky_ws`.

## Announcing on the LAN

A WebSocket [[server]] on a LAN can announce itself over DNS-SD (multicast DNS). [[Clients|client]] and people then
find it without a typed address: `avahi-browse -r _wireweaver._tcp` on Linux, `dns-sd -B _wireweaver._tcp` on macOS.
The `ww_dns_sd` crate announces any server, on any async runtime or none. Its calls block for a moment (a message to
the responder's thread or a D-Bus round trip) and return.

```rust
use ww_dns_sd::{Advertiser, InstanceId, InstanceName, ResponderChoice, ServiceRecord, Txt};

let txt = Txt::new(
    "/ww",
    &my_api::MY_API_FULL_GID,
    Some(my_api::MY_API_WIRE_VERSION),
    InstanceId::new("tv-living-room")?,
)?;
let record = ServiceRecord::new(InstanceName::new("Living room TV")?, port, txt)
    .with_addresses(ww_dns_sd::interface_addresses(Some("eth0"))?)?;
let mut advertiser = Advertiser::new(ww_dns_sd::start_responder(ResponderChoice::Auto)?, record)?;
// later, when the interface's addresses changed (a new DHCP lease):
advertiser.set_addresses(ww_dns_sd::interface_addresses(Some("eth0"))?)?;
// dropping the advertiser withdraws the record
```

The announcement has the service type `_wireweaver._tcp` and these parts:

| Part | Value |
|---|---|
| Instance name | the caller's, one DNS label (63 bytes), shown to people browsing |
| Host name | `ww-<id>.local`, its own, so it never collides with the machine's |
| Addresses | the caller's, each only on the interface whose subnet holds it |
| Port | the WebSocket server's |
| TXT `path` | the request path of the upgrade, `/ww` |
| TXT `api` | the API crate and version, `blinky_api@0.1.0` |
| TXT `wire` | the wire version of the API root, `w1.0`; left out when unknown |
| TXT `id` | a stable instance id the caller keeps, `a-z`, `0-9` and `-` |

`Advertiser::set_addresses` follows a change of addresses:

- The same set in another order sends nothing.
- A new set replaces the old one; browsers may report the instance gone for a moment.
- An empty set withdraws the record until addresses come back.

Dropping the advertiser withdraws the record with a goodbye, so browsers see it go at once. A process that dies
without dropping it leaves the record in caches until its TTL runs out. Avahi drops a dead client's records by
itself.

Two responders, each behind a feature of `ww_dns_sd`:

- `MdnsResponder` (feature `mdns`, on by default) answers in-process: the `mdns-sd` crate on its own thread, joined to
  the mDNS group on every interface, nothing to install. It shares port 5353 with Avahi or systemd-resolved on the
  same box.
- `AvahiResponder` (feature `avahi`) registers with the system's Avahi daemon over D-Bus (`zbus`), where the
  in-process one can't run: port 5353 held without `SO_REUSEPORT`, a sandbox without multicast. Avahi must be
  installed and running there.

`start_responder(ResponderChoice::Auto)` starts the in-process one and falls back to Avahi when it fails to start;
`InProcess` and `Avahi` pick one. Multicast DNS stays on its link: the LAN doesn't see a server in a VM behind NAT,
or on another subnet.

`examples/blinky`'s `blinky_ws_device` serves the blinky API over WebSocket from a PC and announces it: `cargo run -p
blinky --example blinky_ws_device -- --id blinky-demo --interface eth0`.

!!! warning "Everything announced reaches the whole LAN"

    Every device on the link sees the record, unauthenticated: the server's addresses and port, the API it serves
    with its version, and the instance id. Announcing makes a server easy to find. Anyone who could guess or scan
    the port reached it before, and a WebSocket server takes any client that connects. Peer authentication is
    planned as TR-24, `ws-auth`.

    Announce only a server that everyone on that network may find. Never put a secret in the TXT entries or the id:
    hash a machine id with an application secret rather than announcing it raw. Pass only the addresses of the
    interfaces meant for the announcement.

`ww_dns_sd` itself reads nothing from the network except through its responder. `mdns-sd` parses incoming queries,
limited by its packet size, and Avahi parses them in its own daemon. Before anything goes out, `ww_dns_sd` checks
every value the caller passes against DNS limits. The instance name, the id, the path and each `key=value` must fit
in 255 bytes, and a record has at most 16 addresses.

## Finding servers on the LAN

`ww_dns_sd::Discovery` (feature `mdns`) browses the LAN for `_wireweaver._tcp` (CLT-82). It keeps the list of
[[servers|server]] current as they come, change address and go. It runs on a thread of its own, without an async
runtime.
Each `FoundServer` has its instance name, port, path, TXT `api`, `wire` and `id`, and its addresses, IPv4 first.

`wire_weaver_client` re-exports it under its `dns_sd` feature (off by default). `discovery::urls` hands a
`ClientConfig` a source of WebSocket URLs, which the [[client]] asks again at every connect and reconnect attempt. A
keep-trying client therefore follows a server to its new address after a DHCP change:

```rust
use wire_weaver_client::discovery::{self, Discovery, Select};

let discovery = Discovery::start()?;
discovery.on_change(move || ctx.request_repaint()); // called from the browsing thread
for server in discovery.servers().iter() {
    println!("{} {:?} {:?}", server.instance(), server.api(), server.addresses());
}
let client = MyClient::config(|c| {
    c.websocket_urls_from(discovery::urls(
        &discovery,
        Select::Name("Living room TV".into()),
        vec!["ws://100.64.0.5:7590/ww".into()], // tried after the found addresses: a saved or VPN address
    ))
})
.connect_keep_trying()?;
```

`Select` picks a server by instance name, by TXT `id` (stable across renames) or by [[API crate]]. Until the
browser finds the server, an attempt has only the fallback URLs. Without fallback URLs it finds no device, and the
next attempt asks again. Browsing stops when the program drops the last clone of the `Discovery`.

`Discovery::fed()` gives a discovery that the caller fills by hand instead, for tests or servers known some other way.
`ww_dns_sd::Browser` is the browser underneath, for a caller that keeps its own list.

The browser runs `mdns-sd` in-process, on every interface. On Android the app must hold a
`WifiManager.MulticastLock` while it browses, or the Wi-Fi driver drops the multicast answers. Browse only while the
app is on screen. The `dns_sd` feature builds without `usb`, so a WebSocket-only client (an Android app) builds no USB
code.

A found server is only what someone on the LAN announced. Nothing authenticates the names, and link setup still
checks the API. The browser checks values read from the LAN against the same limits as announced ones. It skips a
record that breaks them, and keeps at most `SERVERS_MAX` servers.

## Simulated WebSocket in tests

With the [[client]]'s `in_process` and `ws` features, `wire_weaver_client::in_process::ws_device(path)` registers a
device that speaks WebSocket over an in-memory pipe instead of TCP (TR-22). The host connects with
`ClientConfig::in_process_path(path)` and runs the `ws` [[transport]]'s own client over the pipe. It has the same
handshake and one binary message per link message. The device serves the returned `WsPort` with `IoSocket`, `WsConnection`, `WsTx` and
`WsRx`, as it would a TCP listener.

Nothing waits in a kernel, so a test on tokio's paused clock (`start_paused`) drives both ends exactly. The order of
the host's and the device's [[frames|frame]] is the same on every run. ww_stdlib's `tests/dfu_scenarios` pins its
WebSocket transcripts this way (`1L-UPD-BULK`, `2R-APP-STEP`). It keeps one run over a real TCP socket, which checks
that the update gets through. The same holds for UDP, see [Simulated UDP in tests](udp.md#simulated-udp-in-tests).

## Wire format

Each [ww_link](../advanced/link_layer.md) message is one binary WebSocket message:

```text
| kind: u8 | payload ... |
```

`kind` is `ww_link::Kind`, and the payload is what the same message carries over other media. The hello keeps this
form for good: kind `04` and its payload ([the frozen hello](../advanced/link_sessions.md#the-hello),
`ww_link::hello::ws`).

WebSocket has its own framing on top of TCP, a reliable [[byte stream]]. WireWeaver therefore doesn't use
[ww_framer](../advanced/framer.md): it never splits messages or packs them together, and there is nothing to
re-synchronize on. Small messages still share TCP segments. The host buffers them until the [[event loop]] flushes
(after the accumulation time) and writes them out in one go.

The host's socket has `TCP_NODELAY` set. Without it, Nagle's algorithm would hold back a flush while an earlier
segment waits for its ACK. That would add up to a delayed-ACK timeout (tens of ms) to a [[request]].

A Text message drops the [[connection]]. The WebSocket library answers Ping and Pong, but the link doesn't need them:
`ww_link` pings keep it alive.
