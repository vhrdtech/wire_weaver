---
level: advanced
---

# RTT in depth

[RTT](../basic/rtt.md) serves a device over a [[debug probe]] and connects to it. This page adds the framing on a
[[byte stream]], the cost in flash and instructions, and the timing settings.

RTT turns the debug probe that is already attached to a dev board into a [[transport]]. Two [[ring
buffers|ring buffer]] in the device's RAM carry the data: an _up_ channel (device → host) and a _down_ channel (host → device).
The probe reads and writes them over SWD or JTAG. RTT needs no USB peripheral and no UART wiring, and it works next to
`defmt` logging, which uses another RTT channel.

RTT helps when a board has no USB, or when something else already uses the USB peripheral. It also lets you try an API
out before any transport hardware exists.

## Device side

`ww_device` supports RTT behind its `rtt` feature, on top of the [rtt-target](https://docs.rs/rtt-target) crate.
Create the channels with `rtt_init!`, hand one pair to `rtt_server()` and run the same [[server]] loop as for USB
([how the device runs a session](../advanced/link_sessions.md#how-the-device-runs-a-session)):

```rust
use ww_device::rtt::{RttBuffers, RttConfig, rtt_server};
use ww_device::{EmbassyClock, LinkConfig};

const MAX_MESSAGE_LEN: usize = 1024;
static RTT_BUFFERS: StaticCell<RttBuffers<MAX_MESSAGE_LEN>> = StaticCell::new();

let channels = rtt_init! {
    up: {
        0: { size: 1024, mode: NoBlockSkip, name: "defmt" }
        1: { size: 2048, mode: NoBlockSkip, name: "ww_up" }
    }
    down: {
        0: { size: 2048, mode: NoBlockSkip, name: "ww_down" }
    }
};
rtt_target::set_defmt_channel(channels.up.0);

let link_config = LinkConfig::new(
    blinky_api::BLINKY_API_FULL_GID,
    server_impl::api_hash(),
    server_impl::image_facts(),
    ww_client_server::COMPACT_VERSION,
);
let mut server = rtt_server(
    link_config,
    channels.up.1,
    channels.down.0,
    EmbassyClock,
    RttConfig::default(),
    RTT_BUFFERS.init(RttBuffers::new()),
);
server.run(&mut state).await;
```

`examples_mcu/rp2/src/bin/ww_rtt.rs` (`just run rp2 ww_rtt`) and `examples_mcu/nucleo_g0b1re/src/bin/ww_rtt.rs`
(`just run nucleo ww_rtt`) are complete examples, serving the same blinky API as `usb_blinky`. `examples/blinky`
has the matching host side: `cargo run -p blinky --features rtt --example blinky_rtt -- --chip STM32G0B1RETx`.

## Host side

`wire_weaver_client` connects over RTT with the `rtt` feature, through [probe-rs](https://probe.rs). Select it with
`ClientConfig::rtt(target, speed_hz)`, where `target` is the probe-rs chip name (the same one `probe-rs run --chip`
takes) and `speed_hz` is the SWD / JTAG clock (`None` for the probe's default):

```rust
let blinky = Blinky::config(|c| c.rtt("RP2040".into(), None)).connect().await?;
```

On the host, a connect picks the probe, attaches to the running firmware and then polls the channels.

**Probe selection.** With a single probe connected, the [[client]] uses it. Otherwise, pick one with
`usb_vid_pid(..)`, `serial_eq(..)` or `serial_contains(..)` placed _after_ `.rtt(..)`. Filters before it describe the
device behind the probe, which the host can't know before connecting. They don't select the probe, so a driver
crate's config works as is: `Blinky::default_config().rtt("RP2040".into(), None).serial_contains("820102657".into())`.

Link setup checks the device's API as usual. The client doesn't try WireWeaver USB when RTT is selected.

**Attaching** doesn't reset the core: the host attaches to the running firmware as it is. probe-rs halts the core for
a few milliseconds to clear hardware breakpoints, on attach and on detach. Then the host scans RAM for the RTT control
block.

The scan is slow on chips with a lot of RAM: about 1.5 s on an STM32G0 with 144 KiB, through an ST-LINK V2-1. The firmware may have just started and not set up RTT yet. The host therefore repeats the scan for up
to 2 s, and scans at least once, however long a single scan takes.

To skip the scan, pass the firmware's ELF file with `.rtt_elf(path)`. The host takes the address of the `_SEGGER_RTT`
symbol from it, and attaching then takes tens of milliseconds. You can also pass the address itself with
`.rtt_control_block_at(address)`. If the running firmware doesn't match the file, the host scans RAM anyway after
0.5 s and logs a warning. A file that can't be read or has no RTT fails the [[connection]].

After that, the host looks up the channels named `ww_up` and `ww_down`. The device side must use these names.
Connecting returns only once all this is done. The host drops whatever a previous host left in the up channel.

Only one program can open a probe at a time. A `probe-rs run` or a debugger session showing `defmt` logs can't run
next to the client.

**Polling.** probe-rs is a blocking API and RTT can't notify the host. A dedicated thread therefore polls the up
channel and writes to the down channel, and sleeps 1 ms whenever there was nothing to do. Each poll is a few probe
USB transfers, so the round trip takes a few milliseconds, depending on the probe.

## Sizing

- `MAX_MESSAGE_LEN` is the longest message the device accepts and the longest reply it can serialize. The device
  reports it to the host as is. `RttBuffers` takes `3 * MAX_MESSAGE_LEN` plus a few bytes of framing overhead.
- `rtt_init!` allocates the RTT channel buffers separately. The device writes one or more messages to the up channel
  in one go, up to `MAX_MESSAGE_LEN` plus framing. In `NoBlockSkip` mode, RTT skips a write that doesn't fit
  entirely. The **up channel must therefore hold at least `MAX_MESSAGE_LEN + 5` bytes**, better twice that.
- `NoBlockTrim` works too. Never use `BlockIfFull`: it spins forever when no host reads.
- The down channel only needs to hold what the host writes between two polls.

## Timing

RTT has no notion of a [[connection]] and can't wake the device. The device polls the down channel every
`RttConfig::poll_interval` (1 ms by default), which limits how fast it answers a [[request]]. It retries a write into
a full up channel at the same interval. A host that is gone shows up as an up channel that stays full for
`RttConfig::write_timeout` (500 ms). In any case it shows up as the link's peer timeout (10 s without a message).

A probe polls the target on its own schedule. The host side therefore sets the round trip (the probe-rs polling
interval, the SWD clock), not the device.

## Framing

RTT is a [[byte stream]]. The host may read what the device wrote in one go in any number of pieces, and the other
way around. The [[framer]] therefore writes every message as a `Full` one, never split across
writes (`Tx::write_full`). The receiver cuts messages out of the byte stream by their length (`StreamTx` / `StreamRx` in
`ww_device`).

The configuration is `RttHead` / `RttChecksum` / `RttTail` from `ww_link`: `U2Head`, no checksum and no tail. The
[[ring buffers|ring buffer]] are in RAM and can't corrupt bytes. `NoBlockSkip` writes are atomic, so nothing is lost
mid-message either.

The device reports its `MAX_MESSAGE_LEN` during link setup, and a host never sends more than that. The framer still
packs many small messages into one write. It collects them for the window the device asks for in `DeviceInfo` (1 ms
by default), and sends control messages right away.

### Finding the hello

Without a delimiter there is nothing to re-synchronize on. The receiver skips a message larger than its buffer, but
it misreads the bytes that follow until the [[transport]] is reset.

The one exception is the hello. Both sides scan
every read for the peer's [frozen hello](../advanced/link_sessions.md#the-hello) before the [[framer]] sees it. A new
session therefore starts cleanly from it. A peer whose framer is of another [[generation]] still has its hello read.

The scan costs about 4 instructions per received byte on a Cortex-M3, against the framer's 8 to 10 for the same
bytes. It adds about 60 instructions per read. A run of `0x30` bytes (ASCII zeros), the first byte of the
[[message head]],
costs up to 21 per byte. A firmware with RTT grows by 1.8 kB of flash and 72 B of RAM. `FEATURES.md` lists the
numbers and how they were measured under EVO-23.

### A payload that looks like a hello

The [[byte stream]] has no checksum, so a payload that holds a whole hello of the peer's role passes for a hello.
Such a hello is 19 bytes in a set pattern: the [[message head]], magic, role, [[generation]] count and token.

On the device, the false hello drops the message it was assembling and starts a new host session. A link that was up
goes down (`LinkEvent::Down(NewSession)`), and the device answers with its own hello. The host drops that hello,
because its token is not this session's. The host's [[requests|request]] then time out, and it sets the link up again.
Only data that carries WireWeaver hellos does this.

## Limitations

- `defmt` logs go to another up channel of the same control block, but nothing can read them while the [[client]]
  holds the probe.
- The receiver skips a message larger than its buffer. The [[byte stream]] then stays out of sync until the next
  link setup (see [Finding the hello](#finding-the-hello)). Both sides announce and respect their maximum message length, so this only happens
  on a bug.

## See also

- [ww_link](../advanced/link_layer.md) — session lifecycle, messages, how the device runs it
- [ww_framer](../advanced/framer.md) — the layout of a [[message head]], `write_full` for [[byte streams|byte stream]]
- [USB](usb.md) — the primary [[transport]]
