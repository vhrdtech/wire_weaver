---
level: advanced
---

# USB inside

The [USB](../basic/usb.md) chapter served a device with `usb_init()` and reached it from a host without looking at
what goes over the bus. This chapter opens that up: the descriptors a device sends, how messages become USB packets,
and how the host keeps the bus busy. Read it to write a device without `wire_weaver_usb_embassy`, to tune throughput,
or to find out why a device doesn't enumerate.

## The interface

A WireWeaver device has one interface of its own, with one OUT endpoint and one IN endpoint. The interface class is
vendor-specific (`0xFF`), so no operating system attaches a driver of its own to it. The host reads and writes the
endpoints directly through [nusb](https://github.com/kevinmehall/nusb).

| Descriptor field | Value | Why |
|---|---|---|
| Interface class, subclass | `0xFF`, `0x00` | Vendor-specific: the operating system leaves the interface alone. |
| Interface protocol | `0x37` ([`ww_link::USB_INTERFACE_PROTOCOL`]) | Names the framing; `0x38` is the framing with a frame counter, below. |
| Endpoints | `0x01` OUT, `0x81` IN | Bulk or interrupt, both of the same packet size. |
| Interface string | the API id | Tells a host the API without opening the device, below. |

The two endpoints are bulk or interrupt endpoints, as the `use_bulk_endpoints` field of `UsbTimings` says. A bulk
endpoint gets whatever bandwidth the bus has left, so it is the faster choice on a quiet bus. An interrupt endpoint
gets bandwidth reserved for it, so its latency holds when other devices load the bus. `UsbTimings::fs_higher_speed()`
and `hs_higher_speed()` pick bulk, `fs_lower_latency()` and `hs_lower_latency()` pick interrupt.

The endpoint descriptor holds the largest packet the endpoint takes. That is 64 bytes on a full-speed bus. On a
high-speed bus it is 512 bytes for a bulk and 1024 bytes for an interrupt endpoint. The host reads it when it opens the interface and
uses the smaller of the two endpoints' sizes as the size of a packet. WireWeaver needs nothing else from the
descriptors, so a device may have other interfaces beside this one.

Three more descriptors serve Windows and diagnostics. Microsoft OS descriptors at the device and the function level
ask Windows to bind its WinUSB driver, so no driver is installed by hand. Three vendor-specific descriptors, types
`0x40` to `0x42`, carry three facts. They are the name and version of the USB stack that wrote the descriptors, the
[[API crate]]'s name and the API's version.

## The device's identity in strings

A host tells devices apart by their [[string descriptors]], which the operating system reads when a device is plugged
in. Anyone who lists devices sees them, so a host knows what a device is without opening it. On Linux, listing
needs no `udev` rule either.

| Descriptor | Holds |
|---|---|
| Manufacturer | The vendor's name. |
| Product | A description, for example `Nucleo G0B1RE blinky`. |
| Serial number | A number unique to the board, for example the MCU's unique id. |
| WireWeaver interface | The API id: `ww:<crate>@<version> h=<hash>[ n=<short name>][ b=<board>][ l=<label>]`. |

An API id reads, for example, `ww:blinky_api@0.1.0 h=042c28cc0c9da99b l=Nucleo on the desk`. `h=` is the first
8 bytes of the API's hash without its doc comments, the same hash that link setup compares. `n=` is the device's
[[short name]], when its API root declares one ([The device's short name](../api/traits.md#the-devices-short-name)).
A host drops a short name that breaks its rules. `b=` is the board the firmware runs on, its number and revision, such
as `b135b`: up to 16 lower-case letters and digits, a letter first, or a host drops it. `l=` is the device's
[[label]], a name its owner gives it. The label is optional and always last, so it may hold any text, spaces
included. A host ignores `key=value` fields it doesn't know, so a later version can add more.

The API id is the interface string, not the product or the serial number, for two reasons. The product string stays
readable for people, and the serial number stays the same across firmware updates. The latter matters on Windows,
which stores a device's settings under its serial number. Linux, macOS and Windows all show interface strings without opening the
device; on Windows that holds for composite devices, which `usb_init()` always builds.

The generated [[server]] holds the API id in `API_ID`, built at compile time. A label is only known at run
time, for example after it is read from flash, so [`wire_weaver::api_id::with_label`] appends it to `API_ID` in a buffer. The blinky
firmware in [`examples_mcu/nucleo_g0b1re/src/bin/usb_blinky.rs`] does that before it starts the USB device:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/usb_blinky.rs:api_id"
```

The revision of a board is often known at run time only, because one firmware image runs on several revisions and
reads resistor straps. [`wire_weaver::api_id::with_board`] appends the board and the label together:

```rust
--8<-- "crates/protocol/wire_weaver/src/api_id.rs:with_board"
```

[`wire_weaver::api_id::Board`] turns `B135` and `B` into `b135b`. A firmware for one revision can build it in a constant.
When the string is full, the label is cut and the board stays whole.

`API_ID_BUF` is a static buffer of 126 bytes, the most text a string descriptor holds, and `with_label` cuts a longer
label to fit. The USB control buffer must hold the longest string descriptor, `2 + 2 × 126` bytes; the 256 bytes of
`UsbBuffers` are enough. A new label shows after the device enumerates again.

On the host, the [[client]] fills a [`wire_weaver_client::DeviceInfo`] from these strings for every device it lists. The config's filters,
such as [`ClientConfig::user_label_eq`] and [`ClientConfig::implements_api`], read it, so choosing a device
opens none of the others. [`wire_weaver_client::list_usb_devices`] returns every device whose interface string is an API id, as `ww
list` does. A device without one is matched by its product string instead.

## Messages in packets

The [[framer]] packs messages into USB packets with the framing [`ww_link::UsbFraming`]. It puts a
[[message head]] of one or two bytes before each message, and no checksum and no tail. A short packet, smaller than the endpoint's size, ends a [[frame]]. USB
already does what a checksum would: each packet has its own CRC, the hardware retries a damaged one, and packets
arrive in order. A bulk endpoint loses no packet within a session either; a host that can't keep up makes the device
wait.

One thing can still be stale, and only after a reconnect. The device may hold a packet armed in its IN endpoint for
the previous host, or half of a message split over several packets. The [setup token](link_sessions.md#setup-token)
of the [[link layer]] removes both. The host drops everything before the reply that carries its [[setup token]],
and the device starts that reply in a fresh frame. A split message that lost a part anyway is dropped by the framer, which knows
from the message heads how much was still to come.

Small messages wait a moment before they go out, so several share one packet. The device says how long in its
link setup reply: the `packet_accumulation_time` of its `UsbTimings`. On a full-speed bus that is 1 ms for higher
speed and 450 µs for lower latency. Link control messages, such as setup, ping and disconnect, go out at once.

### A frame counter for diagnostics

A device built with the `seq-prefix` feature of `wire_weaver_usb_embassy` puts one byte at the start of every packet.
This [[frame prefix]] holds a [[frame]] counter, modulo 16, and the session's epoch, modulo 4. The device announces it
in its interface protocol, `0x38` ([`ww_link::USB_INTERFACE_PROTOCOL_SEQ`]) instead of `0x37`. The host picks the
framing [`ww_link::UsbSeqFraming`] from it when it opens the interface. The two sides therefore can't disagree.

The [link tap](tap.md) then counts lost, repeated and reordered packets. A working USB stack shows none, so the
counter is for finding a broken driver, at the price of one byte per packet. The [[simulated device]]
`in_process::usb_device_framed::<UsbSeqFraming>` has the same counter for tests.

## Transfers in flight

A USB transfer is asynchronous: the host submits a buffer and learns later that it completed. To keep the bus busy,
several transfers must be in flight at once. That matters most for IN, where the host must be listening before the
device can send anything. The host keeps a queue of transfers for each direction, as the figure shows.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/usb_queues.svg"
<figcaption>The host keeps 4 OUT transfers and 64 IN transfers in flight. The device can send up to 64 packets before
the host has to catch up.</figcaption>
</figure>

| Direction | In flight | Purpose |
|---|---|---|
| IN | 64 | Reads submitted ahead, so the device can send a burst of 64 packets. |
| OUT | 4 | Writes on the bus; the next write waits for a completion when all 4 are out. |

The buffers are allocated once through nusb, which can make them DMA-friendly where the platform supports it, and
then reused. A completed IN buffer goes back to the bus as soon as the [[framer]] has its packet. A completed OUT buffer
goes back to the pool.

A single transfer has no timeout. The [[link layer]] finds a device that stops answering instead: no message for
10 s ([`ww_link::PEER_TIMEOUT_MS`]) ends the [[connection]]. A device that is busy for a moment, erasing flash for
example, is therefore not cut off.

## Disconnecting

When a [[connection]] ends, the host sends a disconnect message if it still can. It waits a few milliseconds for the
transfer to leave and releases the interface. [[Requests|request]] still waiting for a reply fail with
[`wire_weaver_client::Error::Disconnected`]. A program that calls `disconnect().keep_streams()` keeps its
[[stream]] subscriptions, and they resume on the next connection. That connection may be to another device, or over
another [[transport]].

## Where to go next

- [RTT in depth](../transport/rtt.md) is the next [[medium]]: a [[debug probe]] instead of USB.
- [The link layer](link_layer.md) explains the messages the [[framer]] carries and the link setup that checks the API.
- [The framer](framer.md) explains [[message heads|message head]], checksums and the latency of packing.
- [Capturing traffic](tap.md) records what crosses the link, the [[frame]] counter's statistics included.
