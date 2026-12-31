---
level: advanced
---

# Sharing a device

A USB interface, a [[debug probe]] or a serial port can be open in one process only. When a second program wants
the same device, it finds it busy. This chapter shows how several programs on one PC share a device anyway. A
process that holds the device serves it to others on a [[local socket]]. The [[hub]] is such a process, one per user,
and it holds every device a program asks it for.

The chapters after this one build on it. [Reaching devices through the hub](hub_reaching.md) shows how a program gets
there, and [Python and notebooks](hub_python.md) does the same from Python. [Claims](hub_claims.md) lets one program
have part of a shared device to itself for a while.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/hub.svg"
<figcaption>Three programs share the bench through the hub. The hub holds the one link to the device and answers
the monitor's send on a claimed bus itself.</figcaption>
</figure>

## The shared bench

The example of these chapters is a test fixture on a lab bench, the shared bench. It drives two CAN buses of a board
under test and [[streams|stream]] the board's supply voltage. Its API is in [`examples/shared_bench_api/src/lib.rs`]:

```rust
--8<-- "examples/shared_bench_api/src/lib.rs:root"
```

The `bus[]` [[array]] has one [[resource]] per bus. Its attributes say that a program may [[claim]] a bus. They also
list the pins and peripherals each bus uses and give each bus a name for people. [Claims](hub_claims.md) uses all three.
Each bus is a trait of its own:

```rust
--8<-- "examples/shared_bench_api/src/lib.rs:bus"
```

`sent` is marked `#[effect(read)]`: it changes nothing on the device, so it stays open to every program while
another one holds the bus. The [[client]], the [[server]] and a simulated fixture are in
[`examples/shared_bench/src/lib.rs`].

## Serving on a local socket

A [[local socket]] is a [[connection]] between two processes on the same PC. On Linux and macOS it is a Unix domain
socket, on Windows a named pipe. A device served on one behaves to its [[clients|client]] like any other device. Link
setup, the version check, [[introspection]], pings, [[streams|stream]] and timeouts are the same as over
[USB](../transport/usb.md).

The simulated fixture is a `ww_device::Server` whose [[medium]] is a local socket.
`wire_weaver_client::local_socket::device::device_medium` turns a listener into the [[server]]'s sending and receiving
halves. It serves one client at a time, and the next one waits until the current one leaves:

```rust
--8<-- "examples/shared_bench/src/lib.rs:simulated"
```

The example `shared_bench_sim` in [`examples/shared_bench/examples/sim.rs`] listens in the user's runtime directory and
prints its [[device key]]:

```rust
--8<-- "examples/shared_bench/examples/sim.rs:listen"
```

`listen(&socket, true)` replaces a socket file left behind by an earlier run. Pass `false` when another live process
might own the name. A device key names a device to the [[hub]]. A device on a local socket has a device key made of
`ipc:` and the socket's path:

```rust
--8<-- "examples/shared_bench/src/lib.rs:key"
```

Start the simulated fixture in a terminal of its own and leave it running for the examples of these chapters:

```sh
cargo run -p shared_bench --example shared_bench_sim
```

## Who can connect

A [[local socket]] is for the user who runs the programs, nobody else. Five rules keep it that way:

- `ww_local_socket::runtime_dir()` is the place for sockets. It is `$XDG_RUNTIME_DIR/ww` on Linux (`/tmp/ww-<uid>`
  without it), `$TMPDIR/ww` on macOS and `%LOCALAPPDATA%\ww\run` on Windows. `WW_RUNTIME_DIR` puts it elsewhere,
  which tests use.
- The directory is created with mode 0700, and a looser mode of the user's own directory is tightened. A directory
  of another user, or a symlink, is refused.
- On Linux a socket file has mode 0600. macOS can't set a socket file's mode, so the 0700 directory guards it.
- On Windows the named pipe is owned by the user's account, and its access list has that account alone. Remote
  clients are rejected. A pipe name that already exists is refused, never joined: the hub never shares a name with
  someone else's pipe.
- Both ends ask the OS who is on the other side and drop a [[connection]] of another user. That also covers a name
  squatted by someone else. Unix uses `SO_PEERCRED` or `getpeereid`. On Windows the server reads the token the pipe
  gives it, and the client reads the server process's token.
- On Windows a client opens the pipe at identification level: the server may read who the client is, never act as
  it.

The socket is the trust boundary: every program that connects runs as the same user and could open the device
itself. What a program says about itself when it connects is for people to read, never a permission, as
[Captures and who holds a device](hub_captures.md#who-connects-client-meta) explains.

## The hub process

The [[hub]] is the crate `ww_hub`, with its API in `ww_hub_api`. It holds devices for programs and serves each device to
any number of them over [[local sockets|local socket]]. A [[connection]] names what it wants first: the hub's own API,
or a device by its [[device key]]. [Device tunnels](hub_tunnels.md) explains what the hub does for a device connection.

- **One per user.** The hub holds an OS lock on `hub.lock` in the runtime directory for its whole life. It writes its
  pid, version and start time into that file. A second hub exits at once. The OS releases the lock when the hub dies, so
  a crashed hub leaves nothing that blocks the next one.
- **Started on demand.** A program that wants the hub starts one when none runs, as
  [Reaching devices through the hub](hub_reaching.md#starting-the-hub) describes. `ww hub serve` runs one in the
  foreground.
- **Gone when idle.** The hub exits 5 minutes after its last connection closed. `WW_HUB_IDLE_EXIT` (seconds) or
  `ww hub serve --idle-exit` changes that, `ww hub keep` holds it up for a while, and `ww hub stop` ends it. `ww hub replace` hands it over to a newer
  one ([Handover](hub_handover.md#handover-to-a-newer-hub)).

A program can serve as the hub itself, so that an app shipped alone needs no `ww` installed. `ww_hub::main_if_hub()`
first in `main` makes the executable serve as the hub when it is started with `WW_HUB_SERVE` set, and registers it as
a hub a [[client]] may start. The sweep of the next section begins this way:

```rust
--8<-- "examples/shared_bench/examples/sweep.rs:main"
```

`ww_hub` brings neither a TLS stack nor C code into the program that hosts it. A hub in such a program looks for the
[[API snapshots|snapshot]] a device leaves out on this machine only. Turn on the feature `snapshot_fetch` of
`wire_weaver_client` in the same program to have it [fetch missing ones](../evolution/snapshots.md) as `ww` does.

## The hub's API

The [[hub]] serves `ww_hub_api` as any device serves its API, so [[introspection]], `ww` and the [[dynamic client]] work
on it. [`HubClient`] is its typed [[client]]. `hub_api()` connects it to the user's hub, and `hub_api_at(socket)` to a
hub on another socket. The API has six groups:

| Group | What it holds |
|---|---|
| `registry` | the devices plugged in, held or open, the programs connected, and the changes to both |
| `claims` | resources one program has to itself for a while, see [Claims](hub_claims.md) |
| `buses` | CAN buses that programs share, see [Several programs on one bus](../transport/can.md#several-programs-on-one-bus) |
| `sync` | how the hub keeps its devices' clocks on UTC, see [Clock sync in the hub](hub_clock_sync.md) |
| `captures` | recordings of a device's traffic, see [Captures and who holds a device](hub_captures.md) |
| `info`, `handover` | which hub runs, and replacing it with a newer one, see [Handover](hub_handover.md#handover-to-a-newer-hub) |

`registry().devices()` lists the WireWeaver USB devices plugged in, enumerated but not opened, and every device a
program holds. A device the hub holds itself is `Open`, with its [[connections|connection]]. `registry().clients()`
lists the programs connected to the hub's API, with what each says about itself. `registry().events()` is a [[stream]]
of changes: a device plugged or unplugged, a holder changed, a client joined or left. A client that falls behind misses
changes and reads the lists again.

The viewer in [`examples/shared_bench/examples/viewer.rs`] prints a few supply readings, then the programs connected
and the [[claims|claim]] on the bench:

```rust
--8<-- "examples/shared_bench/examples/viewer.rs:supply"
```

```rust
--8<-- "examples/shared_bench/examples/viewer.rs:clients"
```

Run while the sweep holds bus 0, it prints:

```console
--8<-- "docs/generated/shared_bench/viewer.txt"
```

## Every device in one list

A program that lets its user pick a device needs every device it can reach. Some are held by the [[hub]], some are
plugged in, some are servers on the LAN, and some are served in the program itself. `DeviceList` in
`wire_weaver_client::device_list` gathers them with one call. When a hub runs, its registry comes first, and the devices
the hub doesn't see are found directly. Without a hub, the direct sources alone make the list. A list never starts a hub
and never opens a device.

Each entry, a `ListedDevice`, carries the device's key as the hub and the lock files know it, and what is known without
opening the device. Its `reach` tells how the program reaches the device: through the hub, directly, or both. Its
`state` tells who has the device: nobody, the hub, another program (named from its lock file), or a program the hub lent
it to.

`list()` returns the list as it is now. `watch()` returns a `DeviceWatch`, which keeps the list current: `next()` waits
for the next change (`Added`, `Changed`, or `Removed`), and `devices()` is the list after the changes so far. The watch
follows USB hotplug, the hub's events, the LAN, and the devices served in the program as they happen. Lock files and
debug probes report no changes, so the watch also looks again every 2 seconds (`rescan`). This test leaves out the USB
devices and debug probes of the PC it runs on, and a device served in the test shows up:

```rust
--8<-- "tests/hub_reconnect/tests/device_list.rs:watch"
```

A board on USB that the hub also has open as a [CAN node](../transport/can.md) has two entries, because each has its own
key and state. `boards()` joins the entries that have the same serial number: a `ListedBoard` has the main entry in
`device` and the others in `also`.

[`ww list`](../reference/cli/devices.md#ww-list) prints the list with one row per board.

## Servers on a PC

A [[server]] is generated for firmware by default, with `no_alloc = true`. Its [[handlers|handler]] take
[[borrowed]] arguments and return borrowed values (`&str`, `RefVec<'i, T>`, `Foo<'i>`). These values are written
straight into the reply buffer.

A server on a PC, such as the [[hub]], a simulator or a test bench, usually keeps its data in `String` and `Vec`
values. With `no_alloc = false` its handlers take and give [[owned]] types. The hub's own API is served this way:

```rust
--8<-- "crates/host/ww_hub/src/api.rs:codegen"
```

A handler then returns an owned value, here a `Vec` of the owned form of a user type:

```rust
--8<-- "crates/host/ww_hub/src/api.rs:owned_handler"
```

| In the API | `no_alloc = true` handler | `no_alloc = false` handler |
|---|---|---|
| `String`, `&'i str` | `&str` | `String` |
| `Vec<T>`, `RefVec` | `RefVec<'_, T>` | `Vec<T>` |
| `Foo<'i>`, a user type | `Foo<'_>` | `FooOwned` |
| `u8`, `Fixed`, a type without lifetime | the same | the same |

The rule holds for [[method]] arguments and return values, [[property]] values and their errors, [[sink]] items,
[[stream]] items and a deferred method's `<method>_send_return`. Two kinds of item stay borrowed: `const` items, and
framework types such as `ValidIndices<'_>`, the valid indices of an [[array]]. `ww api scaffold my_api --alloc` prints
every handler with these signatures.

A [[client]] can't tell the two kinds of server apart, because an owned value is written with the bytes its
borrowed counterpart gives. The cost is on the server. An owned value is serialized into a growable buffer first and
copied after: one allocation and one copy per value. Owned types also have no size bound, so such a server has no
`<METHOD>_REQUEST_MAX_LEN` or `<METHOD>_RESPONSE_MAX_LEN` consts.

## Where to go next

- [Reaching devices through the hub](hub_reaching.md): when a program's [[connection]] goes through the [[hub]], and how
  it starts one.
- [Claims](hub_claims.md): the sweep's [[claim]] on bus 0, and what it refuses to the other programs.
