---
level: advanced
---

# `ww list`, `ww introspect`, `ww call`, `ww lifecycle`, `ww arm` and `ww hold`

These commands find a device, show what it offers, and use it. None of them needs code that was generated for
the API: `introspect` and `call` build everything from the [[introspection]] data that the device sends.

## `ww list` { #ww-list }

`ww list` lists the devices that report a WireWeaver API id, without opening them. The information comes from the USB
[[string descriptors]] (see [USB](../../transport/usb.md)), so the command works even while another application is
connected to a device. On a Nucleo G0B1RE with the blinky firmware it prints:

```ww
--8<-- "docs/generated/blinky/board/nucleo_g0b1re_list.txt"
```

- `LOCATION` is the [[transport]], the bus and port chain, and the VID:PID. The first part, such as `005-1`, is what
  `--usb-path` expects.
- `API` is the name and crate version of the API that the firmware implements, from its USB string descriptor, and
  `HASH` is its signature. The [[wire version]] ([`w2.3`](../../std_library/ww_version.md)) is not in that descriptor, so
  `ww list` cannot show it without connecting. `ww info` does, once the link is set up.
- `LABEL` is the user label that the firmware set, if any.
- `BOARD` appears when a listed device names its board: the number and revision, such as `b135b`.
- `ALSO` appears when the [hub](hub.md) has a listed board open as a [CAN node](../../transport/can.md) too. It has the
  node's key and state, for example `can:can0:3 open (hub)`. A board on USB and a CAN node are one row when they have
  the same serial number.

Only the devices that fit the [device selection](../../advanced/choosing_a_device.md#the-filters) are shown, so
`ww list` is also the way to check what a set of filters, or a `ww.toml`, selects. When some of the filters come from
`ww.toml`, a note on standard error says so.

While a [ww hub](hub.md) runs, the command asks it first and then adds the devices that the hub doesn't see. A
`STATE` column appears when a device isn't free: open in the hub, held by a program, or lent. `--direct` leaves the
hub out. A program gets the same list from code, see
[Every device in one list](../../advanced/hub_sharing.md#every-device-in-one-list).

`--plain` prints one device per line with `key=value` fields and no table:

```ww
$ ww list --plain
usb 003-1 c0de:cafe "VHRD" "WireWeaver Generic" serial=09000F000251313438333634 api=all_gpio_api@0.1.0 hash=5ff989a95162d4d7 via=both state="open (hub)"
```

`via` tells how the device is reached (`hub`, `direct`, or `both`), and `state` is the `STATE` column's text. `also`
is the `ALSO` column's text, on lines that have one.

`--probes` lists the [[debug probes]] for [`--rtt`](../../advanced/other_connections.md#through-a-debug-probe), with the
program that holds each one:

```ww
$ ww list --probes
PROBE        VID:PID    SERIAL                    STATE
STLink V2-1  0483:374b  066DFF485671664867023837  held by g0b1re (pid 4242) for STM32G0B1RETx
```

The device behind a probe is not known before connecting, so this table has no API column. `ww --rtt CHIP info` shows
it.

`--can` alone lists the CAN buses this PC can open, each with the name to type:

```text
BUS                   SHORT          STATE             BIT RATE     PRODUCT                         LABEL
ww_can:0B135A01@RATE  ww_can@RATE    free              in the name  B135B                           left
gs_usb:0035003A@RATE  gs_usb@RATE    plugged in        in the name  candleLight USB to CAN adapter
can0                  -              up, error active  500k         SocketCAN interface
```

It opens no bus and no device. `RATE` is the bus's bit rate, which a USB adapter needs and a SocketCAN interface
already has: `500k`, `1M`, or `1M/5M` for CAN FD. `SHORT` is a name that is easier to type: the prefix alone for the
only adapter of its kind, else `ww_can:LABEL` with the board's user label. A board whose API this machine has not seen
shows as such, with the command that reads it. A name that opens nothing, in any command, answers with the closest name
and this list, and the shell completes the names after `--can`.

`--can BUS` lists the nodes of a [CAN bus](../../advanced/other_connections.md#on-a-can-bus). By default `ww` only
listens: each node sends a heartbeat once a second with its node id, state, uptime and hashes of its API and unique id.
`ww` sends no frame of its own, though its controller acknowledges frames, as every controller on the bus does.
`--listen-ms` sets how long it listens. `--roll-call` then sends one node info read to every node, and each answers
with its API hash, serial number and firmware version. The `PRODUCT` column is the API's short name, else its crate
name, or `unknown API` with the hash when this machine has not seen the API: build its firmware here, or connect to
the node once with `ww introspect --can BUS:NODE`. `SERIAL` is the board's serial number, the same text as over USB. A
node that sends none shows its 16-byte unique id in hex, which `ww bus ls` shows for every node.
[`ww hub status`](hub.md) shows the product and serial of the CAN nodes the hub has open.

```sh
ww list --can                            # the CAN buses of this PC
ww list --can ww_can@1M                  # listen only
ww list --can can0 --roll-call           # also read every node's product, serial and firmware
```

```text title="ww list --help"
--8<-- "docs/generated/cli/list.txt"
```

## `ww introspect` { #ww-introspect }

`ww introspect` connects to the selected device, downloads its [[introspection]] data (see
[the API model](../../nomicon/model_bundle.md)) and prints the API as a tree of [[resources]]. The tree shows the
resource ids, the [[methods]] with their signatures and the [[properties]] with their access mode. It also shows the
[[streams]] and [[sinks]], the nested traits, the arrays of resources and the doc comments.

A summary follows the tree. It counts the resources, traits and types and gives the size of the full API bundle and of
the data that the device sent. It ends with the referenced crates and the API hash.

A device may leave traits and types that are known from [snapshots](../../evolution/snapshots.md) out of its
introspection data. The command puts them back first, and it counts any that it could not put back as not included. The
command fails with an error when the device provided no introspection data.

The tree looks the same as the one that [`ww api tree`](api.md#ww-api-tree) prints from source code. The bench supply
example, with the doc comments left out, looks like this:

```ww
--8<-- "docs/generated/bench_supply/introspect.txt"
```

In a tree, `impl name[]: crate::Trait` is a nested trait, and `[]` marks an array of them. A property shows its access
(`const`, `ro`, `rw`, `wo`) and whether it is observable. A `stream` runs from the device to the host, and a `sink`
from the host to the device.

The values of [`const` items](../../api/constants.md) outside of arrays of traits are read from the device and shown
after their type. Byte vectors show in hexadecimal, and the names of structs and enums are left out. `--no-values` skips these reads.

An [`exact_units::Fixed`](../../std_library/units_in_tools.md#a-fixed-in-ww) shows what its numbers are in and its
bounds after the type, such as `rw property window: Fixed<Second, Milli, u16, Range<1, 5000>> [ms, 1..=5000]`. Its
values print with their unit, exactly as stored (`1730000000000000 µs`, `4 KiB`). Indices and [[sequence numbers]] print
what they count (`#3 (Sample)`, `seq 41 (Frame)`). `ww observe`, `ww stream` and `ww explain` print values in the same
way.

With `-t`, all the types that the API refers to follow the tree, by their index in the bundle. Structs list their
fields and enums their variants and [[discriminants]], each with its size kind (`unsized`, `final structure`,
`self-describing`, `sized`) and an enum with its representation:

```ww
$ ww introspect -d -t
...
types
├─ 0 enum ww_gpio::Level sized, repr u1
│  ├─ 0 Low
│  └─ 1 High
├─ 1 enum ww_gpio::IoPinEvent sized, repr u2
│  ├─ 0 RisingEdge
│  ├─ 1 FallingEdge
│  └─ 2 Custom(u8)
...
```

```text title="ww introspect --help"
--8<-- "docs/generated/cli/introspect.txt"
```

## `ww call` { #ww-call }

`ww call` calls a [[method]], reads a [[property]] or writes one on any device, from its [[introspection]] data alone.
The argument is a Rust expression, the same one that [`ww explain`](explain.md) reads. It is a method call, a method
without arguments by its name, a property by its path, or a property write. Quote it when it holds parentheses or spaces.

```sh
ww call led_on                     # a method without arguments
ww call 'set_led(true)'            # a method with an argument
ww call gain                       # a property read
ww call 'gain = 8'                 # a property write
ww call 'channel[1].enabled'       # a property in an array of traits
```

The command prints the return value or the value read, or `()` for a method that returns nothing and for a write.
Numbers with a unit print with it. A value outside the bounds of its type is refused before anything is sent. A
method's `Err` is printed as an error, with exit code 1:

```ww
--8<-- "docs/generated/bench_supply/call_errors.txt"
```

```text title="ww call --help"
--8<-- "docs/generated/cli/call.txt"
```

## `ww lifecycle` { #ww-lifecycle }

`ww lifecycle show` prints for each [[trait level]] what the device writes when a hold is closed or lost, when it goes
down and when it starts. It also prints the terms of the hold, the program that has it, and how the last one ended, with
the writes that failed. It takes no hold.

A level without a declaration under a held one is shown as covered by that hold. A level that drives something and
declares nothing is shown as such. `--json` prints the same as JSON.

```sh
ww lifecycle show                  # every level
ww lifecycle show motor            # one level and what is under it
ww lifecycle show 'supply[1]'      # an element of an array, quoted for the shell
```

`ww lifecycle test` tries the protection. It takes the hold, moves the outputs away from their safe values, stops the
signs of life and compares what the device did with what it promised for `lost`. A bool is moved by inverting it,
anything else needs `--set`.

**It drives outputs.** It asks at a terminal first, and refuses without one unless `--yes` is given. The outputs are
left in their safe state. The exit code is 1 when a promise is broken or could not be proven.

`DEVICE` is the device's serial number or hub key. It is left out when a flag, a variable or `ww.toml` selects the
device, and refused next to a selection of another one. The same holds for `ww hold`.

```sh
ww lifecycle test 0B135A01 motor --set speed_target=100
ww --websocket ws://127.0.0.1:8080/ww lifecycle test motor
```

```text title="ww lifecycle --help"
--8<-- "docs/generated/cli/lifecycle.txt"
```

```text title="ww lifecycle show --help"
--8<-- "docs/generated/cli/lifecycle_show.txt"
```

```text title="ww lifecycle test --help"
--8<-- "docs/generated/cli/lifecycle_test.txt"
```

## `ww arm` { #ww-arm }

`ww arm [DEVICE] LEVEL -- CMD` runs any program with a level [armed](../../advanced/arming.md) for it. `ww` pings the
device while the program runs. It disarms the level as closed when the program exits with code 0, and as lost otherwise,
then exits with the program's code. On a device that takes [holds](../../advanced/holds.md) it takes one.

```sh
ww arm 0B135A01 motor -- ./sweep.sh
```

```text title="ww arm --help"
--8<-- "docs/generated/cli/arm.txt"
```

## `ww hold` { #ww-hold }

`ww hold [DEVICE] LEVEL -- CMD` runs any program under a hold, so that a shell script or an old tool is protected too.
`ww` takes no [[claim]] with the hold, so that the program can write the
level. `ww` gives the signs of life while the program runs. It ends the hold as closed when the program exits with code 0, and
as lost otherwise, then exits with the program's code. SIGTERM and SIGHUP sent to `ww` are passed on to the
program. When `ww` itself dies, the device acts after the hold time.

```sh
ww hold 0B135A01 motor -- ./sweep.sh
```

```text title="ww hold --help"
--8<-- "docs/generated/cli/hold.txt"
```
