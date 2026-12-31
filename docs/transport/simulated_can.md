---
level: advanced
---

# Simulated CAN bus

A protocol on a CAN bus has to survive what the bus does to it. A more urgent frame goes first, a frame arrives
twice, or a slow node loses one. Real hardware shows these cases rarely and never on demand. The `ww_can_sim` crate
simulates the bus in memory, so a test can ask for each of them and gets the same run every time.

Nodes attach to a `Bus` and exchange frames. The simulated controllers behave as real ones do. The lowest
identifier wins the [[arbitration]], and a frame takes as long as its bits take, stuff bits included. A frame that
nobody acknowledges is sent again. What the identifier's bits mean is up to the protocol under test.

This test sends a frame to a node that answers with the same frame:

```rust
--8<-- "crates/tools/ww_can_sim/tests/it/book.rs:ping"
```

A device under test serves its API on a node through `ww_can_sim::Driver` (feature `ww_device`), the node as the
CAN driver of `ww_device`'s `CanSink` and `CanSource`. A host reaches it through a `CanInterface` on another node.

`ww_can_sim::HoldDriver` is the driver of a device on a bus with a schedule. It can
[hold the device's frames back](can.md#holding-frames-back-for-a-schedule). `Node::set_interrupt_delay` makes the
interrupts of a node late, as they are on a busy processor. The driver also [sends a stop](can.md#sending-a-stop), with
`HoldDriver::with_stop_buffer` from a dedicated transmit buffer of the simulated controller. `HoldDriver::with_max_age`
drops [published values that are too old](can.md#how-old-a-published-value-may-get).

## Time on the bus

The bus needs tokio's paused clock (`start_paused = true`), and no real time passes in a test. While something is on
the wire, the bus moves the clock to the nanosecond at which the next thing happens. Before that, it lets every other
task run until it has nothing left to do. An answer is therefore queued at the very time the question arrives,
however loaded the machine is.

- Tokio's own timers fire on whole milliseconds, also on the paused clock. `Bus::sleep` waits for shorter times, for
  example to act in the middle of a frame.
- A runtime holds one bus, because two would both move its clock.
- Everything the bus has to wait for runs inside the runtime. The clock moves past a thread or a real socket.

## Faults

Nothing goes wrong until a test asks for it. `Bus::inject` puts a fault on the next transmission. Here the last bit
of the first frame is wrong. The receiver has accepted the frame by then, but the sender sends it again, which is
called [[double reception]]:

```rust
--8<-- "crates/tools/ww_can_sim/tests/it/book.rs:twice"
```

For faults over a longer run, `Bus::set_faults` takes a closure that decides about each transmission:

```rust
--8<-- "crates/tools/ww_can_sim/tests/it/book.rs:hook"
```

The table lists what can go wrong and how a test asks for it.

| What happens | How |
|---|---|
| An error frame destroys the frame, and the sender repeats it | `Fault::Error(field)` |
| One receiver sees a wrong CRC and destroys the frame for all | `Fault::ReceiverError(node)` |
| The receivers get a frame twice, or only some of them get it | `Fault::LastEofBit { missed_by }` |
| One receiver loses a frame without anyone noticing | `Fault::Overrun(node)`, or a node that doesn't read its RX FIFO |
| Frames with equal identifiers overtake each other | `TxOrder::Priority`, the default mode of the bxCAN controller |
| A node goes [[bus-off]] and comes back | 32 failed transmissions in a row, or `Node::force_bus_off` |
| A node loses power, also in the middle of its frame | Drop its `Node` |
| Two nodes use the same identifier for different frames | Send them at the same time |

After 128 sequences of 11 recessive bits, a node is back from bus-off. `Recovery::Manual` waits for the firmware to
ask for it first.

## The log

`Bus::log` returns what happened, and `Bus::candump` writes it in the format of `candump -L`, with errors as
SocketCAN error frames. Tools that read such logs can read it, and
[`ww bus decode`](../reference/cli/bus.md#ww-bus-decode) shows its Chorus messages by name. This is the log of the example with the double
reception, where the second line is the error in the end of the first frame:

```text
--8<-- "docs/generated/can_sim/twice.log"
```

## What is not simulated

- Remote frames, and overload frames other than the one after an error in the last bit of a frame
- Bit timing: sample points, oscillator tolerance, and the delay of the cable
- Classic controllers on a CAN FD bus, which would answer each CAN FD frame with an error
