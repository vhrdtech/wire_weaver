---
level: advanced
---

# Stops in an interrupt

A stop is a [CAN](can.md) frame of level 7, the highest priority, which is reserved for it. A server reads its frames
in a task. When that task runs a long [[handler]], or another task keeps the processor busy, a stop waits like every
other frame. A motor that must stop now can't wait for that.

On the STM32G0 and STM32H7, `wire_weaver_can_mcan` can therefore hand a stop to a function of your firmware directly in
an interrupt (TR-52). The frame then goes on to the server, which answers and logs it as any other request.

This path complements a stop circuit in hardware and does not replace one. A broken bus carries no stop, and a
processor that hangs runs no function.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/can_stop.svg"
<figcaption>The controller sorts the frames. A stop has a FIFO and an interrupt of its own.</figcaption>
</figure>

## How a stop passes the other frames

The priority is in the top 3 bits of the 29-bit identifier. A filter of the controller compares only these bits and the
destination, and puts a stop into the second receive FIFO, RX FIFO 1. All other frames go into RX FIFO 0 as before. A
burst of other frames thus never takes the place of a stop.

The controller has two interrupt lines. RX FIFO 1 is alone on line 1, and everything else is on line 0. You give line 1
a higher interrupt priority, so a stop also interrupts the driver while it handles other frames.

The controllers of the STM32H7 also have dedicated receive buffers. They can't be used here, because such a buffer
compares the whole identifier, and the identifier holds a count that changes with every frame.

## Setting up a node

The `can_blinky` firmware for the STM32G0B1 has the feature `can_stop`, which is off by default. With it, a stop
switches the LED off. These are the function and its `StopReceiver`:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/can_blinky.rs:on_stop"
```

The driver starts with two other calls than on a node without stops:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/can_blinky.rs:start_with_stop"
```

The vector of line 1 calls the `StopReceiver`, and the vector of line 0 calls `wire_weaver_can_mcan::on_interrupt` as
before:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/can_blinky.rs:stop_interrupt"
```

Four things need attention:

1. **Lower the priority of all other interrupts.** The hardware abstraction layer `embassy-stm32` leaves every
   interrupt at `P0`, the highest priority, and interrupts of one priority don't interrupt each other. Set all others to
   `P4` or lower before you unmask the vectors. An STM32G0 has only four levels, which embassy-stm32 calls `P0`, `P4`,
   `P8` and `P12`: there `P1` to `P3` are the same as `P0`, and a stop waits until the other interrupt is done.
2. **Keep room in the queue.** The third parameter of `RxQueue` is the number of places that only stops take. A stop
   then reaches the server even when other frames fill the queue. `McanCan::new_with_stop` doesn't compile with 0.
3. **Count the filters.** `set_filters_with_stop` uses two filter elements for each filter. An STM32G0 has 8 elements,
   so it takes up to 4 filters. On an STM32H7, the message RAM layout needs an RX FIFO 1. Without one, the change to
   normal operation fails with `RxFifoWatermarkOutOfRange`.
4. **Set the filters again after a change.** A node that gets a new node id calls `set_filters_with_stop` in
   `McanCan::reconfigure`. After a plain `set_filters`, stops reach only the server.

Every node and host on the bus needs a WireWeaver version after 0.27.2. Versions up to it send the
[time of the bus](can.md#the-time-of-the-bus) at level 7, and each of these messages would call the function.

A node that doesn't use a `StopReceiver` keeps the filters and the code it had.

## What the function gets

The function gets a `Stop` with the identifier, the data of the frame, and the controller that received it. It decides
itself whether the frame is the stop it waits for:

- **The destination.** `CanFilter::MULTICAST` accepts the frames to every group. A node that uses this filter compares
  `id.destination` with its own groups.
- **The meaning.** The data is the raw frame. On CAN FD, it starts with the head of the first message. A long message
  comes in several frames, and each of them calls the function, so a stop belongs in one frame.

The function runs in an interrupt. Keep it short: switch an output off, or set a flag that a control loop reads. It must
not wait and must not panic.

### When it is called more than once

A sender repeats a frame when it saw an error, and [redundant buses](redundant_can.md) bring one copy each. The
first frame calls the function. A frame with the same identifier and the same data within 50 ms is a repeat and doesn't
call it. The server still gets every frame, so the counts of the link stay right.

After 50 ms, the same frame calls the function again. A sender that restarts begins its count at 0 again, and its stop
must not be taken for an old one. Two calls for one stop are better than none.

The [[handler]] of the server can also run twice for one stop. The server drops a repeated frame by its count, but not a
stop that is published to all nodes or to a group. Such a stop can be the first one after a restart of its sender, with
the count of the last one before. A stop sent to one node is a call, and its repeat is dropped.

Write the function and the handler so that a second run does no harm. Also expect a late one, which may come long after
the stop was released:

- A stop that no bus could deliver is kept, and goes out when a bus works again.
- With `Hold::with_stops_on_every_bus`, or from a sender that doesn't use `CanStop`, a redundant bus that was down can
  deliver its copy when it works again. Without that option, the other buses give the stop up a copy window after one
  bus delivered it. They give it up only while the firmware
  polls the CAN halves or runs `RedundantCan::run`.

On redundant buses, the server can miss a stop that follows closely after a restart. The receiver takes a frame for a
copy when the last stop from that node had the same count and came less than two
[copy windows](redundant_can.md#how-copies-are-told-apart) before. That is 4.2 ms at 1 Mbit/s. A later stop always
passes. With a [schedule](time_triggered.md#several-buses), the time of the blocks in between comes on top.

One `StopReceiver` serves all redundant buses of a node. Buses that are independent of each other need one each.

## What still delays it

The function runs after the whole frame has arrived. Then only a few things can delay it:

- **Critical sections.** They hold back every interrupt, also those of the highest priority. The driver uses short ones
  itself, and the longest of them empties RX FIFO 0. Look for long ones in your firmware.
- **Interrupts at the same priority**, see above.
- **Another stop** that the function handles at this moment.

The way to the server can change the order a little. A stop follows the frames that came before it. A frame that arrives
while the function runs can get ahead of the stop.

### On an STM32G0

All FDCAN controllers of an STM32G0B1 share two interrupt vectors, and each vector also belongs to a timer:

| Vector | Shared by | With stops |
|---|---|---|
| `TIM16_FDCAN_IT0` | Line 0 of FDCAN1 and FDCAN2, and TIM16 | All other CAN work, at a lower priority |
| `TIM17_FDCAN_IT1` | Line 1 of FDCAN1 and FDCAN2, and TIM17 | Stops, at the highest priority |

This has a cost:

- With two controllers in use, the handler of line 1 calls `StopReceiver::on_interrupt` for both of them each time.
  Their stops are handled one after the other.
- The interrupt of TIM17 would run at the priority of the stops and delay them. Use another timer for interrupts. The
  counter and the outputs of TIM17 are free.
- The processor, a Cortex-M0+, has only 4 interrupt priorities, and the stops take one of them.

### On an STM32H725

Each of the three controllers has two vectors of its own, such as `FDCAN1_IT0` and `FDCAN1_IT1`, so no timer shares
them. Give the line 1 vectors of redundant buses the same priority.

### Errata

The errata sheets ES0548 Rev 4 (STM32G0B1) and ES0491 Rev 9 (STM32H72x and STM32H73x) list nothing about receive FIFOs,
filters, or interrupt lines of the FDCAN. One item concerns reception, 2.15.1 in ES0548 and 2.22.1 in ES0491,
"Desynchronization under specific condition with edge filtering enabled". The controller then answers a good frame with
an error frame, and the sender repeats it. The workaround is to disable edge filtering, and the `canzone` driver
leaves it off.
