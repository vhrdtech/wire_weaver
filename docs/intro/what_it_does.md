---
level: basic
---

# What WireWeaver does

This chapter walks through every area that WireWeaver covers, one section each. Every section says what the area is
for and lists the chapters that teach it. Read it to see what is there before you start, or come back to it later
to find the chapter for a task.

The figure follows one call from a host program to a device and back. Each layer of the call is one area of this
chapter.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/what_it_does.svg"
<figcaption>A request goes down the host's layers, across a transport and up the device's. Each row is one area of this
chapter, and ShrinkWrap encodes the bytes at every step.</figcaption>
</figure>

## Your data on the wire

[[ShrinkWrap]] is the [[wire format]]: it turns your structs and enums into bytes and back. A `bool` takes one bit,
small numbers take a nibble, and the format stores no field names. It reads in place, without copying and without an
allocator, so a firmware can read a message straight out of its receive buffer. The format also works on its own,
for a radio packet or a record in a log file.

A type is [[evolvable]] by default: a later version may add fields, and old and new readers still read each other's
bytes.

- [Your types on the wire](../basic/types_on_the_wire.md) puts a first struct into bytes.
- [Borrowed and owned](../basic/borrowed_and_owned.md), [Built-in types](../basic/built_in_types.md) and
  [Types that change](../basic/types_that_change.md) follow it.
- [Why a wire format of its own](wire_format.md) compares its sizes with eight other formats.

## An API as a Rust trait

An [[API trait]] lists what a device offers. It has four kinds of items, and the figure shows which way each one
goes:

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/api_items.svg"
<figcaption>The four kinds of items. A method and a property are a request and an answer; a stream and a sink carry
values one way, one after another.</figcaption>
</figure>

- A [[method]] is a call with arguments and a return value: `fn set_led(on: bool) -> bool`.
- A [[property]] is a value a host reads, writes or both, such as a mode or a gain.
- A [[stream]] sends values from the device to the host, such as readings. A [[sink]] sends them the other way.
- A nested trait groups items, and an [[array]] of them serves several channels of the same kind.

The chapters that teach them:

- [A device on your PC](../basic/first_device.md) and [Methods](../basic/methods.md) for methods.
- [Properties](../basic/properties.md) and [Watching a value](../basic/observing.md) for properties.
- [Streams and sinks](../basic/streams.md) and [Channels](../basic/channels.md) for the rest.

## Numbers with their units

A number in an API carries its unit, its [[step]] and its limits in its type. A temperature in hundredths of a kelvin,
stored in an `i16`, is `Fixed<Kelvin, Centi, i16>`. On the wire it is the same two bytes as a bare `i16`, so the type
costs nothing. [[Clients]], the command line tool and Python then know what the number means, and they refuse a value
outside its [[bounds]] before they send it.

- [Numbers that know their unit](../basic/units.md) introduces these types.
- [Temperatures and timestamps](../basic/temperatures.md) adds [[points]] on a scale and readings with their time.

## Server and client from one source

`ww_codegen!` generates the [[server]] for the firmware and the [[client]] for the host from the [[API trait]]. The
server works without an allocator and without an operating system. The generated code never touches the [[transport]],
so the same device code runs in a simulation on your PC and on a board. The host's client can be called with
`async`, blocking or promise-style calls.

Errors are part of the API. A [[method]] returns its own error enum or one of the [[common errors]] every API shares, and
the host handles both with one `?`.

- [A device on your PC](../basic/first_device.md) builds both ends.
- [On a real board](../basic/board.md) runs the same device code on a Nucleo board.
- [Errors](../api/errors.md) covers what a call can return.

## Getting connected

A transport carries the bytes between host and device, and [[transports]] come in two kinds. A packet transport
delivers whole packets with their boundaries: USB, UDP and WebSocket are of this kind. A byte [[stream]] delivers bytes
without boundaries, so WireWeaver marks where each message starts and ends. RTT, the [[debug probe]]'s channel, is a
byte stream, and so are a TCP [[connection]] and the input and output of a command. A UART is a byte stream that loses
bytes, so WireWeaver adds a checksum to each packet there.

A [[client]] and a [[server]] on the same computer need no device between them. The in-process transport connects them
inside one program, and a [[local socket]] connects two programs, as the [[hub]] does.

Two layers sit between the API and every transport. The [[framer]] packs small messages into one packet and splits
large ones across several. The [[link layer]] checks that the two ends speak compatible versions of the API before
the first call.

- [Choosing a transport](../basic/transports.md) compares the transports, and the chapters after it cover each one.
- [When the device goes away](../basic/connection_loss.md) keeps a host trying while a device resets or is
  unplugged.

## Tools that need no generated code

A device carries a description of its own API, and [[introspection]] lets a tool read it. The `ww` command line tool
lists the devices it finds, prints a device's API tree, calls [[methods]], reads, writes and [[observes]] [[properties]], and
updates firmware. The Python module builds an object for the device at run time, so a script calls
`dev.set_led(True)` on any firmware without a build step. Both check units and [[bounds]] as the Rust [[client]] does.

- [From the command line](../basic/command_line.md) introduces `ww`.
- [From Python](../basic/python.md) introduces the Python module.
- [Python in full](../python.md) covers [[streams]], observing and log files from a script.

## The standard library

Most devices need the same things: pins, serial ports, buses, firmware information, a log, a firmware update. The
[[standard library]] has ready-made [[API traits]] for them, such as `ww_gpio`, `ww_uart`, `ww_can_bus`, `ww_i2c` and
`ww_dfu`. A device builds its API from these traits and its own items. Every tool that knows a standard trait then
works with every device that serves it.

- [Using the standard library](../std_library/using.md) builds a device from standard traits.
- [A UART bridge](../std_library/uart_bridge.md) bridges a serial device to the PC.
- [A device that tells about itself](../std_library/device_info.md) adds the information every device reports.

## Changing an API without breaking it

Firmware and host programs are updated at different times, so an old host meets new firmware and the other way
round. WireWeaver lets an API grow in a way that keeps both working. New [[methods]], [[properties]] and fields come with a
version mark, and both ends compare versions when they connect. The [[evolution checker]] compares two versions of an
API and says whether the change breaks anything, so you learn it before a device ships.

- [Changing your API](../basic/changing_your_api.md) adds a method to the first device and runs the checker on it.
- [Evolution in depth](../evolution/versions.md) covers versions, the rules for each kind of change, and hosts that
  talk to several [[generations]] of a device.

## Watching a running device

A host can [[observe]] a [[property]] instead of reading it again and again: the device sends each new value as it
changes. A motor controller with dozens of variables at several rates can be watched live this way. The device
grants the host a budget of bytes per second for it. [[Streams]] can send values in [[batches]], keep [[running totals]], and
compress series of samples. [[Counted streams]] tell the host when an item was lost.

- [Watching a value](../basic/observing.md) is the Basic chapter.
- [Observing in depth](../advanced/observe_levels.md), [batching](../advanced/batched_streams.md) and the
  [motor controller](../examples/motor_demo.md) cover the rest.

## Beyond one device and one host

The same API can be served by more than a device:

- A program can use the API as a plain Rust trait in the same process ([local trait](../advanced/in_process.md)). It
  can switch to a remote device later without changing its calls.
- A [[server]] can have many [[clients]] at once, on a device as well as on a computer. A program on a PC serves its API to
  many clients ([A service on the PC](../advanced/pc_service.md)). A firmware serves several hosts over UDP
  ([several hosts on one port](../transport/udp.md#several-hosts-on-one-port)). Several hosts on a WebSocket device
  and nodes on a CAN bus are planned (`SRV-88` and `TR-6` in [`FEATURES.md`](https://github.com/vhrdtech/wire_weaver/blob/master/FEATURES.md)).
- A slot in an API can hold an API known only at run time ([mounts](../advanced/mounts.md),
  [wasm modules](../advanced/modules.md)). Such an API can be an extension served by another process, or a
  WebAssembly module loaded onto the device.
- The per-user [[hub]] holds the devices of a computer and shares each of them between several programs
  ([local sockets and the hub](../advanced/hub_sharing.md)).

## What it costs on a microcontroller

Firmware lives with small flash, little RAM and interrupts that must stay short. WireWeaver measures what its code
costs there. It measures the flash of a [[server]] and of each feature, the stack of the hot paths, and the
instructions of the encoders. The measurements are part of the repository and run again when the code changes.

- [What a server costs in flash](../articles/flash_budget.md) gives the flash of a server, feature by feature.
- [Code size on small CPUs](../serdes/code_size.md) explains where the bytes of the [[wire format]] go.

## What is done and what is planned

Each area has more items than this chapter names, and some are planned rather than done. The feature trackers of
WireWeaver and of the repositories it uses list every item with its status, and the Reference links them.
The next chapter, [A first look](first_look.md), runs a small device on your PC and calls it.
