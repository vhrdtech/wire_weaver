---
level: advanced
---

# Devices that are not on USB

`ww` searches USB unless you tell it otherwise. Three settings make it connect another way: `--websocket` takes the
address of a device, `--rtt` reaches a board through a [[debug probe]], and `--can` reaches a node on a CAN bus. All
three work with every command that connects, and all three can be kept in [`ww.toml`](ww_toml.md).

## Over WebSocket

`--websocket` connects to one `ws://` address. The [[simulated devices]] of this book listen on one:

```sh
ww --websocket ws://127.0.0.1:8080/ww info
```

The address names the device, so there is nothing to search for. `--api` still works, but `ww` can check it only after
it has connected:

```ww
--8<-- "docs/generated/thermometer/wrong_api.txt"
```

## Through a debug probe

A board without its own USB connector is reached over RTT through the [[debug probe]], with
[probe-rs](https://probe.rs). `--rtt` takes the name of the chip. The firmware serves the API as
[RTT](../basic/rtt.md) shows, and `ww` attaches to it as it runs, without a reset.

```sh
ww --rtt STM32G0B1RETx info                          # the only probe
ww --rtt STM32G0B1RETx --probe 066D counters read    # one of several probes, by a part of its serial number
ww list --probes                                     # the probes, and which program holds each
```

Three settings go with `--rtt`:

| Flag                | Environment variable | `ww.toml` setting | What it sets                                           |
|---------------------|----------------------|-------------------|--------------------------------------------------------|
| `--probe`           | `WW_PROBE`           | `probe`           | the probe: a part of its serial number, `VID:PID` or `VID:PID:SERIAL` |
| `--elf`             | `WW_ELF`             | `elf`             | the firmware's ELF file                                |
| `--probe-speed-khz` | `WW_PROBE_SPEED_KHZ` | `probe_speed_khz` | the clock of the debug wires, in kHz                   |

Without `--elf`, `ww` scans the chip's memory for the place where the two sides meet. The scan takes about 1.5 s for
144 KiB through an ST-LINK. With the ELF file, `ww` reads the address from the file instead. If the running firmware
doesn't match the file, `ww` warns you and scans. `ww counters` and `ww report` also decode with the file, when you
give it as a flag.

`--probe` and `--probe-speed-khz` mean nothing without `--rtt`, so `ww` refuses them:

```ww
--8<-- "docs/generated/thermometer/probe_without_rtt.txt"
```

A board project keeps its probe settings in `ww.toml`. A relative `elf` path there starts at the directory of the
file:

```toml
--8<-- "examples/thermometer/book/probe.toml:device"
```

The shell completes `--rtt` with the chip names that probe-rs knows, and `--probe` with the serial numbers of the
connected probes.

### When a probe is busy

Only one program at a time can use a probe. If another WireWeaver program has it, the error names that program and its
process ID. On Linux, the error also names other programs, such as `probe-rs run` or OpenOCD. The
[[hub]] lets several programs share one probe: see [`ww hub take`](../reference/cli/hub.md).

## On a CAN bus

`--can BUS:NODE` reaches the node with id `NODE` on the bus `BUS`. The environment variable is `WW_CAN`, the `ww.toml`
setting `can`. The bus name says which interface `ww` opens:

| Bus name                         | Interface                                                              |
|----------------------------------|------------------------------------------------------------------------|
| `ww_can@1M`, `ww_can:SERIAL@1M`, `ww_can:LABEL@1M` | a USB board that serves the `ww_can_bus` API, at 1 Mbit/s |
| `gs_usb@500k`, `gs_usb:SERIAL#1@1M/5M` | a gs_usb adapter: its channel, bit rate and CAN FD data bit rate |
| `can0`, `vcan0`, any other       | the SocketCAN interface of that name on Linux, already set up and up   |

```sh
ww --can ww_can@1M:16 info               # node 16, through the only USB board serving ww_can_bus
ww --can ww_can@1M:16 call identify
ww --can can0:3 introspect
```

Without a serial number, `ww_can@RATE` takes the only USB device that serves `ww_can_bus`. With several, the error
lists them, each with the name to type. `ww` opens the bus for the command and closes it when the command ends. The
board then gets its configuration back. Ctrl-C closes the bus too, and `ww` exits with code 130. A second Ctrl-C exits
at once and leaves the bus as it is.

`ww list --can` lists the buses, each with the name to type, and `ww list --can BUS` the nodes of one, see [`ww list`](../reference/cli/devices.md#ww-list).

## What happens to the USB filters

The filters `serial`, `label`, `product`, `manufacturer`, `vid_pid` and `usb_path` describe a USB device. A device
behind a probe, at an address or on a CAN bus has none of these. What `ww` does with such a filter depends on where it
comes from:

| The filter comes from                                  | Example                                  | Result                  |
|--------------------------------------------------------|------------------------------------------|-------------------------|
| a weaker place than `--rtt`, `--websocket` or `--can`  | a `label` filter in `ww.toml`, `--rtt` on the command line | left out, and `ww` names it in its messages |
| the same place, or a stronger one                      | both on the command line                 | refused                 |

A refused filter looks like this:

```ww
--8<-- "docs/generated/thermometer/usb_filter_with_websocket.txt"
```

For the same reason, any two of `--rtt`, `--websocket` and `--can` together are refused.

## Where to go next

- [RTT](../basic/rtt.md) shows how the firmware serves the API over RTT.
- [Choosing a device](choosing_a_device.md) lists the filters.
- [Python: streams that lose nothing](python_streams.md) reads a [[stream]] from Python, complete and in order.
