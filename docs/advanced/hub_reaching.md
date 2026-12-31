---
level: advanced
---

# Reaching devices through the hub

A program reaches a device through the [[hub]] in one of two ways. It names the device by its [[device key]], or it
connects as usual and lets `connect()` decide. This chapter covers both, how a program starts the hub when none
runs, and the `ww hub` command. It builds on [Sharing a device](hub_sharing.md).

## By key

`ClientConfig::hub_device(key)` connects through the [[hub]] to the device with that [[device key]]. The sweep of the
shared bench connects this way, with the device key that `shared_bench_sim` printed:

```rust
--8<-- "examples/shared_bench/examples/sweep.rs:main"
```

The hub opens the device when the first program asks for it. Everything after that is the same as talking to the device
directly: link setup, the version check, calls, [[streams|stream]] and [[properties|property]]. `hub_device_at(socket,
key)` names a hub on another socket, which tests use.

The hub knows four kinds of device key:

| Key | Device |
|---|---|
| `usb:<vid>:<pid>:<serial>` | a WireWeaver USB device, `vid` and `pid` in lower-case hex |
| `rtt:<probe serial>:<chip>` | a device on a debug probe's RTT channel |
| `ipc:<socket path>` | a device another process serves on a local socket, such as the simulated bench |
| `inproc:<path>` | a device served in the hub's own process, for simulators and tests |

`wire_weaver_client::hub::key_of(&DeviceInfo)` gives the device key of a device found by enumeration.

## When `connect()` goes through the hub

A program holds its device directly unless the [[hub]] pays off. A long-lived GUI, a service or a notebook gains
nothing from a hub in between. A loop of short `ww` calls in a terminal gains a lot. Without the hub, each call would
enumerate, open, set up the link and fetch the API again.

So `connect()` decides per device, after it picked one with the usual filters. Nothing changes in user code. The
feature `hub` of `wire_weaver_client` does this, and it is on by default. A program needs it as soon as another program
on the PC hosts a hub. The hub then holds the device, and opening the device directly fails as busy.

A program that takes `wire_weaver_client` with `default-features = false` names `hub` among its features to keep the
routing. Without the feature, every [[connection]] is direct. The feature adds no C code and no TLS stack.

| `HubMode` | `WW_HUB` | What `connect()` does |
|---|---|---|
| `Auto` (default) | `auto` | Through the hub when the hub already holds the device or it was opened often lately; else directly. |
| `Prefer` | `prefer` | Through the hub, starting one if none runs; directly when no hub can start or serve the device. |
| `Required` | `required` | Through the hub, starting one if none runs, or fail. |
| `Direct` | `off` | Never through the hub. When the hub holds the device, the open fails as busy, naming the hub. |

`ClientConfig::hub(mode)` wins over the environment. A config that doesn't set it takes `WW_HUB`, else `Auto`. So
`WW_HUB=off` turns the hub off for every program that leaves the choice to its user. A program that must never share
its device, such as a test bench, sets `Direct` in code.

### Repeated opens

In `Auto` mode, every open leaves a line in `<runtime dir>/ww/opens/<key>`. When the opens within a window reach a
limit, the open goes through the [[hub]], which is started if none runs. The hub then keeps the device open for a while
after the last program left. The rest of the loop then costs a socket round trip per call.

The default limit is 3 opens within 60 s. `ClientConfig::hub_opens(OpenCounter { opens, window })` or
`WW_HUB_OPENS=3/60` changes it. A command line [[client]] counts 1 per open, every other kind of client 1/4. A loop in a
terminal goes through the hub from its third call, while a GUI restarted twice doesn't. The kind comes from the
program's [[client meta]], which [Captures and who holds a device](hub_captures.md#who-connects-client-meta) describes.

### What is routed

The open counter counts USB devices only. A [[debug probe]] has rules of its own, and so has a device on a
[[local socket]] that takes one host at a time (`ClientConfig::ipc_exclusive()`). Both go through the [[hub]] when the
hub holds them, when their holder hands them over, and in `Prefer` or `Required`. A holder hands a device over in a
[[handover]], which [Handover](hub_handover.md) describes.

Other [[transports|transport]] connect directly, unless the program names the device with `hub_device`.
`connect_blocking()` routes on a multi-thread tokio runtime and connects directly on a current-thread one.

## Starting the hub

`wire_weaver_client::hub::ensure_running(start)` is what `connect()` uses, and any program can call it:

1. When someone holds `hub.lock`, a [[hub]] runs: wait until it answers on its socket.
2. Otherwise take `hub.start.lock`, waiting up to 5 s for another starter, and check `hub.lock` again. Two programs
   starting a hub at once get one hub.
3. Remove a socket file that a hub that is gone left behind.
4. Start the newest hub executable, detached, with `WW_HUB_SERVE=1` and its stderr in `<runtime dir>/ww/hub.log`.
   The hub logs there too, see [the hub's log](#the-hubs-log).
5. Connect to the socket every 20 ms until the hub answers, for 2 s at most. A hub that exits before it answers fails
   the start with its exit status.

In `Auto` and `Prefer`, a hub that can't be had means a direct [[connection]], with a log line saying why. In `Required`
it is the connect error.

### The hub's log

A hub that a client started logs to `<runtime dir>/ww/hub.log`: devices and CAN buses opened and closed, programs that
come and go, handovers, and every warning. The next hub appends to the same file. At 1 MiB the older half goes.
`WW_HUB_LOG` sets another filter in the syntax of `RUST_LOG`, for example `ww_hub=debug,warn`; the program that starts
the hub passes it on. `ww hub serve` in a terminal logs to stderr instead.

### The executable

The executable is `WW_HUB_EXE` when that is set. Otherwise it is the newest of these that answers `--hub-version`:

- the program itself, when it calls `ww_hub::main_if_hub()` first in `main`, as the sweep does;
- `ww` next to the program's executable;
- `ww` on `PATH`.

When none is found, the error says how to get one: `cargo install wire_weaver_cli`, `WW_HUB_EXE`, or
`main_if_hub()`.

## Keeping a device in the hub

`ww hub take DEVICE` starts the [[hub]] if needed and has it open the device now and keep it. Every program then
reaches the device through the hub from its first call. `DEVICE` is a [[device key]] or a USB serial number, and
`wire_weaver_client::hub::take(key)` does the same from a program.

## The `ww hub` command

`ww hub` is a [[client]] of the [[hub]]'s API, with six subcommands ([reference](../reference/cli/hub.md)):

| Subcommand | What it does |
|---|---|
| `status` | which hub runs, who started it, its idle exit and the time left, the open connections |
| `who` | who holds each device, also without a hub, see [Who holds a device](hub_captures.md#who-holds-a-device) |
| `keep SECONDS` | holds the hub up for a while; `forever` is the largest value, `off` ends it |
| `stop` | ends the hub |
| `replace` | hands the hub over to a newer one, see [Handover](hub_handover.md#handover-to-a-newer-hub) |
| `serve` | runs a hub in the foreground |

`ww list` answers from the hub when one runs. The hub's device list carries the location, label and API hash.

## Where to go next

- [Python and notebooks](hub_python.md): the same routing from Python.
- [Device tunnels](hub_tunnels.md): what the [[hub]] does with a [[connection]] to a device, and what it costs.
