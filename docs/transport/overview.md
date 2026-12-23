---
level: advanced
---

# Connecting in depth

[Choosing a transport](../basic/transports.md) picks a [[transport]] and runs the thermometer over two of them. This
page lists the host features and device crates of every transport, and the stages of a connect that you can measure.

Generated [[server]] and [[client]] code does no IO of its own. The same API runs over any
[[medium]], and you pick the medium when connecting. On the host, each transport is a feature of `wire_weaver_client`; on the device, of `ww_device` (or the
`wire_weaver_usb_embassy` crate for USB).

## Which one to pick

| Transport                   | Use it for                                                                          | Host feature | Device side                          |
|-----------------------------|-------------------------------------------------------------------------------------|--------------|--------------------------------------|
| [USB](usb.md)               | MCU boards: fast, no drivers on any OS, hot-plug, many devices told apart by serial | `usb` (default) | `wire_weaver_usb_embassy` (embassy-usb) |
| [RTT](rtt.md)               | a board with a debug probe attached and no USB to spare, early bring-up              | `rtt`        | `ww_device`, `rtt` feature            |
| [WebSocket](websocket.md)   | devices on a network that can run TCP, Linux boards, simulators in another process  | `ws`         | `ww_device`, `ws` feature             |
| [UDP](udp.md)               | devices on a network, telemetry where a lost event beats a stall                    | `udp`        | `ww_device`, `udp` feature            |
| [CAN](can.md)               | several devices on a CAN or CAN FD bus, by node id                                  | `can`, with `socketcan` or `gs_usb` | `ww_device`, `can` module |
| [UART](uart.md)             | a board with no USB to spare, or one wired to a Linux board's UART                  | `uart`       | `ww_device`, `uart` module            |
| in-process                  | tests and simulators: the device runs in the same process                           | `in_process` | `ww_device::Server` on channels       |

I2C as a [[transport]] is planned.

## Connecting

The [[client]] config names the [[medium]]; the rest of the code doesn't change:

```rust
let blinky = Blinky::new().connect().await?;                                    // USB, driver's default filter
let blinky = Blinky::config(|c| c.usb().serial_eq(serial)).connect().await?;   // USB, one device of several
let blinky = Blinky::config(|c| c.rtt("RP2040".into(), None)).connect().await?; // RTT through a debug probe
let blinky = Blinky::config(|c| c.websocket_url("ws://192.168.1.10:8080/ww")).connect().await?;
let blinky = Blinky::config(|c| c.udp_addr("192.168.1.10:9000")).connect().await?;
let blinky = Blinky::config(|c| c.in_process_path("sim/blinky".into())).connect().await?;
```

`connect_blocking()` does the same without an async runtime of your own. After connecting, every [[transport]] behaves
the same: link setup with a version check, [[introspection]], pings and timeouts, [[streams|stream]].

## Where a connect's time goes

A connect runs in stages. Each stage is a debug `tracing` span named in `wire_weaver_client::connect_spans`, so any
subscriber can time them:

| Span                    | Stage                                                                              |
|-------------------------|------------------------------------------------------------------------------------|
| `ww_connect`            | the whole `connect()` or `connect_blocking()`                                      |
| `ww_connect_validate`   | the config is checked, the client's own introspection data prepared                |
| `ww_connect_select`     | a transport finds the device and starts the event loop                             |
| `ww_connect_scan`       | within the select stage: USB devices or debug probes are listed and matched        |
| `ww_connect_route`      | within the select stage: the ww hub is asked for the device (feature `hub`)         |
| `ww_connect_link`       | until the link is up and the device's API version known                            |
| `ww_connect_open`       | within the link stage: the medium is opened (USB: open and claim the interface)     |
| `ww_connect_handshake`  | within the link stage: link setup with the version check                           |
| `ww_connect_learn`      | the device's API: introspection data unless the client has it, the API match       |
| `ww_connect_introspect` | within the learn stage: introspection data from the cache or the device             |

A device's own command line can show them with `-v`: `ConnectUi::show_phases` of the crate `ww_connect_cli` prints each
phase as it ends.

`just connect-bench` prints these spans per round, for in-process devices or a blinky board on USB (`--transport
usb`). It uses the generated async or blocking [[client]] or `DynClient` (`--client`), and one client or many at once
(`--clients`). It runs a new process with an empty cache, then one with the machine's own cache. The first round of
each process is a cold connect, and later rounds are warm.

## How the layers fit

The [framer](../advanced/framer.md) packs messages from the generated code into [[frames|frame]]. Many small
messages share one USB packet or UDP [[datagram]], and the [[framer]] splits a big one across several.

The [link layer](../advanced/link_layer.md) on top of the framer sets up the session (versions, buffer sizes). It
keeps the session alive with pings and ends it with a reason. It also runs the device's [[event loop]]. WebSocket and in-process
[[connections|connection]] carry whole messages and skip the framer. The simulated USB device of
`in_process::usb_device` keeps the framer, to test exactly what goes over USB.
