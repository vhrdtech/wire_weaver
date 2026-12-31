---
level: advanced
---

# UART in depth

A UART sends bytes over one wire in each direction, and a PC sees it as a serial port (a COM port on Windows). This
page connects a [[client]] to a board over such a line, and explains what the line costs and what noise does to it.

Use a UART where the board gives you nothing better. It may have no USB peripheral, or its USB port may be taken. It may
also sit next to a Linux board that has a free UART. Where the board has USB, use [USB](usb.md). It is faster, it needs no baud rate,
and it repeats a damaged packet by itself.

## Host side

Enable the `uart` feature of `wire_weaver_client`, then name the port and the baud rate:

```rust
--8<-- "examples/blinky/examples/uart.rs:port"
```

The port is opened with 8 data bits, no parity, one stop bit, and no flow control. The client holds it exclusively
until the [[connection]] ends, so a serial terminal can't read the same port meanwhile.

There is no discovery. A serial port doesn't say what is connected to it, so device filters, such as the serial number,
don't apply before connecting. Link setup still checks the API of the device that answers.

`uart_stream(opener)` carries the same bytes over a stream that your program opens, for example a serial port server
on the network. The tests use it for a simulated line.

## Device side

The `ww_device::uart` module is the device end. It works with any UART driver. You implement two traits for the halves
of the driver: `StreamSink` for the transmitter and `StreamSource` for the receiver. `uart_server()` then makes a
[[server]] of them. In this example from the tests, both halves are ends of a simulated line:

```rust
--8<-- "crates/device/ww_device/src/tests/uart.rs:uart_server"
```

In firmware, put the `UartBuffers` in a `static`, so that they never take room on the stack. They take three times the
longest message, one [[frame]], and 202 bytes.

The driver has three duties:

- **Receive without gaps.** Bytes arrive whether the server reads them or not. The driver collects them by DMA or in an
  interrupt, in a [[ring buffer|ring buffers]] that lasts for the longest time a [[handler]] takes.
- **Continue after a line error.** An overrun or a framing error loses bytes, which the checksum catches. `read` clears
  the error and reads on. An error that `read` returns ends the link.
- **Never wait forever to send.** With hardware flow control, a host that is gone blocks the line. `write_all` then
  gives up after a while.

A firmware without an async runtime implements `BlockingWrite` for the transmitter and gives a `BlockingUartSink` to
`blocking::Server`.

## Packets on the line

A UART has no packets and no checksum, so `ww_framer::uart` adds both. Each [[frame]] goes out as one packet:

| Bytes | Content |
|---|---|
| 1 | The delimiter `00`. |
| 5 or more, one more for every full 254 bytes | The frame and its CRC-32, encoded with COBS. |
| 1 | The delimiter `00`. |

COBS rewrites the bytes so that no `00` is left among them. A `00` on the line therefore always ends a packet. A
receiver that lost its place finds it again at the next `00`, as the figure shows. A packet of a 64-byte frame takes 71
bytes on the line.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/uart_packets.svg"
<figcaption>Noise hits the second packet. Its CRC-32 fails, and the third packet arrives whole.</figcaption>
</figure>

The host sends frames of up to 64 bytes, so a small device needs only a small receive buffer. The device chooses its
own frame length, up to 1024 bytes. A longer frame spends fewer bytes on overhead, and more is lost when noise hits it.

## What noise costs

A changed, lost, or doubled byte costs the packet that it hits, and no other. Nothing is sent again:

- A request or a reply in that packet is lost, and the call ends with a timeout.
- A [[stream]] [[event]] in that packet is lost, as over [UDP](udp.md).
- The link stays up. It goes down only when nothing arrives for 10 seconds, and both sides ping more often than that.

A damaged packet passes the CRC-32 by chance once in 2<sup>32</sup>, about 4 billion. The checksum guards against
noise and not against an attacker, because anyone on the wire can compute it.

## A host that starts again

A program that is killed says no goodbye, and its next run counts frames from 0. The device would take those frames
for late ones of the old session. The [frozen hello](../advanced/link_sessions.md#the-hello) prevents that: it is a
packet of its own without the frame counter, and the device starts a new session when it arrives. The new run
therefore connects at once.

## Why COBS and a CRC-32

The usual alternative to COBS is escaping, as SLIP and HDLC do. It puts an extra byte before every byte that looks like
a delimiter. The table compares both for a frame of 64 bytes. The instructions are counted in QEMU for a Cortex-M0+ at
`opt-level = "z"`; they are not cycles.

| | COBS with a CRC-32 | SLIP without a checksum |
|---|---|---|
| Bytes on the line, usual | 71 | 66 |
| Bytes on the line, worst | 71 | 130 |
| Instructions to encode, worst | 2703 | 2555 |
| Instructions to decode, worst | 2087 | 1959 |
| Flash, both directions | 860 B | 214 B |

SLIP is smaller, but its worst packet is almost twice as long as the usual one. Buffers and timeouts have to fit the
worst packet, so COBS wins on a small device.

The COBS instructions include a CRC-32 with a lookup table. The table takes 1 KB of flash and is off by default.
Without it, the CRC-32 of the frame takes 6364 instructions instead of 855. Turn on the `table-256` feature of
`ww_crc` when the CPU can't keep up with the line.

A CRC-16 would save 2 bytes per packet and no time, and it would let one damaged packet in 65536 pass. A lost byte
moves every byte after it, and no CRC is guaranteed to detect that. Only the length of the CRC then decides how often a
damaged packet passes.

## Testing

`just fuzz-uart-line` runs the packets over a line that changes, loses, and doubles bytes. The receiver must recover
at the next undamaged packet, and deliver only packets that were sent. `just test` replays its seeds. The tests of
`wire_weaver_client` connect a host and a device over a simulated line with noise.
