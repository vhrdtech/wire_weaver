---
level: advanced
---

# Link sessions

A [[link session]] is one [[connection]] between a host and a device, from link setup to its end. Link setup checks
that both sides can read each other before any [[request]] goes over the link. This chapter walks through link setup, the
hello that opens it, and how the host and the device run a session. It builds on [The link layer](link_layer.md).

## From setup to disconnect

The host opens every session. It sends a hello, the device answers with its own, and three more messages exchange
the versions. The figure shows the whole session.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/link_session.svg"
<figcaption>Link setup takes four messages each way. After it, data and pings go both ways until either side sends a
disconnect.</figcaption>
</figure>

Setup checks two things, in this order:

1. The hello carries one [[generation]] number for each layer below your API. A mismatch stops setup and names the
   layer, as [The hello](#the-hello) shows.
2. `DeviceInfo` carries the device's API: its crate, its version and its [wire line](../evolution/versions.md#the-wire-version).
   The host refuses a device whose API is on another line than its [[client]], and the device refuses such a host with
   `Disconnect(IncompatibleVersion)`. A dynamic host, such as `ww`, has no API of its own and is always taken.

The host sends its hello again every 50 ms, up to 5 times, and then gives up. Once `LinkReady` arrived, the link is
up. Each side sends a `Disconnect` when it stops, if it still can. Neither side relies on getting one: no message for
10 s ends the link as well.

## Setup token

A new session can start while the previous one still has bytes on the way. The device may hold an answer for a host
that went away, or the rest of a split message. An old `DeviceInfo` must not be taken for the new one.

So the host picks a random, non-zero 64 bit number for each [[connection]], the [[setup token]], and puts it into its hello
and its `LinkSetup`. The device echoes it in its hello, its `DeviceInfo` and its `LinkReady`.

- The host drops everything before the device's hello with its token, and a `DeviceInfo` or `LinkReady` with
  another one.
- The device takes `LinkSetup` only with the token of the last hello, and only when the
  [[generations|generation]] matched.
- A `DeviceInfo` with another token, received while the host waits for `LinkReady`, shows that an older hello
  arrived late and restarted the device's session. The host then sends its hello again, up to 5 times, within the
  same link setup timeout. A second `DeviceInfo` with its own token is dropped.
- On a hello, the device starts a new session in its transmit [[framer]]. It drops a half-sent message, and the
  answer starts in a fresh [[frame]].

The host never resets the device's USB to get the same effect. A reset is slow, makes the device enumerate again,
and cuts off other programs that use it.

## The hello

Everything after the hello can change between versions, since [[shrink_wrap|ShrinkWrap]] writes it and the
[[framer]] packs it. A break in one of those layers would make the version exchange itself unreadable. The hello is therefore
plain bytes at fixed positions that never change, read before anything else.

The example builds the host's hello with its [[setup token]]:

```rust
--8<-- "examples/link_tour/src/lib.rs:hello"
```

Its 16 bytes, and its [[frame]] on each [[medium]]:

```text
--8<-- "docs/generated/link_tour/hellos.txt"
```

| Bytes | Field |
|---|---|
| 0, 1 | The magic `WW`. |
| 2 | The role: `H` for a host, `D` for a device. |
| 3 | How many generation bytes follow: 4. |
| 4 to 7 | The generations of the framer, the link, shrink_wrap and the API model. |
| 8 to 15 | The setup token, little endian. |

A [[generation]] counts the breaks of one layer's bytes. An addition leaves it alone; additions are negotiated in
`DeviceInfo` and `LinkSetup`. Each generation is the line of its crate's [[wire version]], `w1.0` for generation 1, read
from the crate's `Cargo.toml` at compile time. A later layer gets a byte appended, and a reader takes the four it
knows.

The frame around the 16 bytes is frozen too. On USB and RTT it is the [[message head]] `30 48 10` that the framer
writes for a 16 byte hello. On UDP a CRC-32 follows, and on WebSocket the kind byte `04` comes first. On a serial line
the USB bytes are one [packet](../transport/uart.md#packets-on-the-line) of their own. Both sides write and read this
frame outside the framer, so a peer with a framer of another generation still reads the hello.

A host that reads the hello of a device with a newer framer says what differs:

```rust
--8<-- "examples/link_tour/src/lib.rs:mismatch"
```

```text
--8<-- "docs/generated/link_tour/mismatch.txt"
```

The [[client]] returns this as [`wire_weaver_client::Error::IncompatibleGeneration`], with advice for the host: a device in the field is
stuck with its firmware, a host can be updated. A `Hello` or `DeviceInfo` the host can't read at all is
[`wire_weaver_client::Error::UnknownPeerFormat`], with its bytes. A device built before the hello existed gives
[`wire_weaver_client::Error::IncompatibleLinkVersion`].

## How the host runs a session

The host's [[client]] runs each session as two tasks, one per direction. The sending task drives link setup, decides
when to send a [[frame]], and sends pings. The receiving task decodes messages and checks the versions. It hands
replies and [[stream]] items to whoever waits for them, and notices a silent device.

The split avoids a deadlock. A device usually reads a packet, answers it, and only then reads again. Suppose a host waits for a
write to finish while it doesn't read. It blocks the device, which can't finish its answer, and the device in turn
blocks the host's write.

With a task that always reads, the device always gets its answer out, so the host's
writes always finish. A slow device only makes the sending task wait, and with it the program's calls.

Both halves do no IO themselves: they take messages and the time, and return what to send. The same protocol code
therefore runs over USB, UDP and the simulated [[transports|transport]] of the tests.

## How the device runs a session

The device side is `ww_device`'s `Server`, the [[server]] loop. It answers the hello, checks the host's `LinkSetup`, packs replies and
sends pings. Its loop stays in your code, so the firmware can wait for other things next to the link. The
thermometer of the Basic chapters serves its API this way:

```rust
--8<-- "examples/thermometer_device/src/lib.rs:serve"
```

`wait_until` only waits: for a message, for the server's next deadline, or for the time given. It can be cancelled
without losing a message. `handle` then runs to completion: link setup, your [[handlers|handler]], the replies. A hello while the
link is up means the host program started again without disconnecting: the old session ends and a new one starts.

A firmware without an async runtime uses `ww_device::blocking::Server` instead. Received packets go in with
`on_packet`, from a USB interrupt for example, and `poll(now)` moves time on.

## Where to go next

- [The framer](framer.md) explains the [[frames|frame]] the link messages travel in.
- [Following a reboot](follow_reboot.md) keeps a host connected while the device starts again.
