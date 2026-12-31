---
level: advanced
---

# Redundant CAN

A node with redundant CAN is on two or three [CAN](can.md) buses at once, so that a bus that breaks costs nothing.
The node sends every frame on all its buses, and a receiver takes the first copy and drops the others. When one bus
breaks, also in the middle of a message, the copy on another bus arrives as if nothing happened. No call fails, nothing
runs twice, the order stays, and the code that makes a call does not change.

Use it for commands that must arrive, such as one that fires a burn wire, and for wiring that moves or can be damaged.
The story [Two cables](../stories/05_two_cables.md) shows a whole program.

[[Redundant CAN]] sits below [link sessions](../advanced/link_sessions.md) and
[Chorus](../api/chorus.md), so both use it in the same way. No byte is added to a frame or a message, and the nodes
agree on nothing at setup.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/redundant_can.svg"
<figcaption>The same frame goes on both buses. The receiver takes the copy that comes first, here from bus 1.</figcaption>
</figure>

## How copies are told apart

Every frame of the bus link has a 6-bit count in its identifier, one count per source node and priority class. A node
on one bus uses it to drop repeats and to see gaps. A node on several buses uses it to find copies.

The sender stamps the count once and queues the same frame, with the same identifier, on every bus. A second equal
message, such as the same setpoint sent twice, gets the next count, so it is not mistaken for a copy.

The receiver passes a frame with a new count on at once, whichever bus it comes from. A frame with the same source,
priority, and count from another bus is the copy, and the receiver drops it. It also compares a short checksum of the
two copies and counts a difference.

The count wraps after 64 frames, so a very late copy could look like a new frame. The [[copy window]] prevents this.
It is the time that the 31 shortest frames take on the bus:

| Bus | Copy window |
|---|---|
| Classic CAN, 1 Mbit/s | 2.1 ms |
| Classic CAN, 500 kbit/s | 4.2 ms |
| CAN FD, 500 kbit/s and 2 Mbit/s | 3.5 ms |

The sender takes a waiting frame back once another bus sent it one window ago. The receiver remembers a frame for two
windows. The difference leaves room for a frame that was on the wire when the sender took it back. Every node on the
buses uses the same window.

### Copies that a schedule holds back

A [schedule](time_triggered.md) holds ordinary frames back during a block, on each bus by itself. The copy on the second
bus can then come one copy window and one block after the first copy. A node with the schedule and the bus's time does not
count the time of a block. Any other receiver, such as a PC, learns the length of the blocks from the bus. Nothing is added
to a frame for that.

Two frames of priority 6 within one copy window on a bus are slots. The time between the ordinary frames before and after
them is at least as long as the block. For two such times more than two copy windows, the receiver still knows an ordinary
frame. It drops a later one as the copy only when all of these are true:

- The source, the priority, and the count are the same.
- An 8-bit checksum of the content is the same.
- The bus did not bring the frame yet, and no later frame of the same source and priority.

The receiver does not use a longer window for every frame, because that would drop new frames. A count comes back after 64
frames, and the shortest 64 frames take 2.06 copy windows. A receiver whose filters drop the 63 frames between sees a new
frame with the same count after that time, and its content can be the same too.

With the rules above, such a new frame is lost only when no bus brings it that brought the earlier one. The first bus
broke in between, for example, and the second one had missed the earlier frame. The sender must also have started again, or
have sent 64 frames of one priority within the time that a frame is known:

| Bus | Known at most | Frames per second of one node and priority |
|---|---|---|
| Classic CAN, 1 Mbit/s | 37 ms | More than 1710 |
| Classic CAN, 500 kbit/s | 75 ms | More than 855 |
| CAN FD, 500 kbit/s and 2 Mbit/s | 64 ms | More than 1005 |

These are the longest times. With a block of 4.5 ms on the CAN FD bus and ordinary frames in every cycle, a frame is known
for 16 ms, and it takes more than 3970 frames per second. Without a schedule nothing changes: a frame is known for two copy
windows.

The receiver has these limits:

- A block counts for at most 8 copy windows, which is 28 ms on the CAN FD bus above.
- The free time between two blocks has to be at least half a copy window.
- At least two slots of a block have to carry a frame, and the filters of the receiver have to let them pass.
- A node without the schedule that sends in a block makes the block look shorter. The receiver goes on with the length of the
  blocks before, which it forgets by an eighth with each block.
- The number of remembered frames must have room for the slots of a block too.
- It reports a missing copy later, up to the longest time in the table.
- A receiver that [votes](#voting-with-three-buses) doesn't learn the blocks. It takes no frame twice. With one of three
  buses broken, it loses a frame whose second copy waited for longer than two copy windows.

## Wiring the buses

Each bus is a complete CAN bus of its own:

1. Give every node one CAN controller and one transceiver per bus. An STM32G0B1 has two controllers, and an STM32H725
   has three.
2. Run a separate pair of wires (CANH and CANL) for each bus, and a ground.
3. Terminate each bus with 120 Ω at both of its ends.
4. Route the cables apart and use separate connectors, so that one damage does not break all of them.

All buses run at the same bit rate and with the same frame type, classic CAN or CAN FD. The library has one setting
for all buses, so they cannot differ by mistake. A node has the same node id on every bus, and two boards with one node
id on one bus are a conflict. Two boards with one id on different buses never hear each other, so no node can report
that conflict.

A node that is on one bus only works with redundant nodes, over that bus. It gets no protection from a break.

The redundant buses end at your boards. A PC sees one bus: it joins one of the buses directly, or it reaches all of
them through a board that is on all of them.

## Setting up a node

The `ww_device` crate has the feature `redundant`. `can::redundant::RedundantCan` takes the transmit halves of the
drivers, one per bus, and `split` takes their receive halves in the same order. It gives back one transmit half and one
receive half, which `CanSink` and `CanSource` use as they use one controller. The number of buses is a const parameter,
and two and three are tested.

The story builds it on simulated controllers. First the drivers, the clock, and the window:

```rust
--8<-- "stories/05_two_cables/src/device.rs:cables"
```

`CopyWindow::classic` takes the bit rate, and `CopyWindow::fd` the nominal and the data bit rate of CAN FD. Then the
receive halves and the server:

```rust
--8<-- "stories/05_two_cables/src/device.rs:server"
```

The two numbers of `split` are the number of recent frames that the receiving half remembers, and the longest frame of
the bus, 8 bytes or 64. Firmware keeps `RedundantCan` in a `static`, and uses `CriticalSectionRawMutex` as its mutex
when the two halves run in tasks of different executors.

On the STM32G0 and STM32H7, take the halves of each controller from `McanCan::split_redundant` of
`wire_weaver_can_mcan` (feature `redundant`) instead of `McanCan::split`. The driver then drops the waiting frames as
soon as a controller goes [[bus-off]], because another bus delivers them. On an STM32G0, FDCAN1 and FDCAN2 share both
interrupt vectors, so each handler calls `wire_weaver_can_mcan::on_interrupt` for both instances.

A send waits for room on each bus that works, at most for the send timeout of 100 ms. `with_send_timeout` changes it.

Frames are taken back while the receiving half is polled, which a waiting server does. When a [[handler]] can run
longer than a window, run `RedundantCan::run` in a task of its own.

## Voting with three buses

With three buses, a node can wait until two copies agree before it passes a frame on. This protects against a
controller that sends or stores wrong bytes with a correct checksum of the bus. Call
`RedundantCan::split_voting` instead of `split`, and name the rule as its first type parameter:

| Rule | With one bus left |
|---|---|
| `Majority<GoOn>` | The node believes that bus. The frames of about two copy windows are lost before the others count as gone |
| `Majority<Stop>` | The node passes no frame on |

With two buses left, both copies have to agree. Only the receiving node votes, and `split` costs nothing more for it.
Voting has limits:

- A frame waits for the second bus, normally for about the time of one frame.
- A frame is lost when no two copies are equal.
- A frame is lost when only one bus brings it, as from a node that is on one bus only.
- A frame is lost when the copy that decides comes after a later frame of the same sender was passed on.
- Frames of other protocols have no count, so each copy is passed on.
- The copies of a time sync differ by design. They wait for a second copy, but their bytes are not compared.

## What happens in a fault

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/redundant_can_break.svg"
<figcaption>Bus 1 breaks and comes back. Bus 2 delivers every frame all the time.</figcaption>
</figure>

| Fault | What happens |
|---|---|
| A short, or another cause of bus-off | The driver drops the frames that wait on that bus. The other bus delivers them. After the recovery, only fresh frames go out on it |
| A bus-off while the other bus is behind | The other bus keeps the frames that neither bus sent, and sends them later |
| A broken wire, so that nobody acknowledges | The frames wait. The sender takes them back once another bus delivered them and a window passed |
| A break in the middle of a long message | The other bus delivers every frame of the message, and no call fails |
| One receiver misses a frame on the bus that is ahead | It gets the next frame first. When that one has the same priority, the late copy from another bus is dropped and counted, so the order holds |
| Every bus is broken | No frame is taken back early. The send timeout ends the send, and the session ends as it does on one bus |

A bus that is full is normal in a long message, so the sender waits for room as long as that bus still sends. A bus
that is stuck delays the sender once, for at most a window and a half after its queue is full. That is 3.1 ms at 1
Mbit/s. After that the sender skips it.

A bus that works again joins in by itself. It first gets one frame for trial, and only after the other buses sent every
frame that it missed. It therefore never overtakes them. It stops waiting for a bus that sends nothing: after 4 windows
when nobody acknowledges there, and after 32 windows, 66 ms at 1 Mbit/s, when other nodes keep that bus busy. A slower
bus has longer windows: give `RedundantCan` a send timeout above 32 of them (`with_send_timeout`), or a send can fail
while it waits.

## Time on several buses

A node on several buses follows the Chorus time leader through every bus that works, and can be the leader itself.
Its `RedundantCan` and its server share a `BusSyncs` for that: pass it to `RedundantCan::with_own_bytes` and to
`with_time_on`, with a `NodeTime::on_buses`. Each sync tells when the one before it started on its own bus, so the
copies differ from bus to bus.

A leader can be on some of the buses only, or lose one. A node on several buses that follows it then passes its time
on to a bus that has other nodes but no leader, one quality worse than the leader's. It does so after the same wait as
a takeover.

## Watching the buses

`RedundantCan::health` returns a `BusHealth` for every bus. A fault that the other bus hides shows here, so a node
should report it.

| Field | Meaning |
|---|---|
| `tx.works` | False while the controller is off the bus or stuck, until a frame went out again |
| `tx.times_off` | How often the controller left the bus |
| `tx.skipped` | Frames that went to other buses only |
| `tx.cancelled` | How often the sender took the waiting frames back |
| `rx.works` | The bus brings frames |
| `rx.last_frame` | When the last frame came from it |
| `rx.missing` | Frames that another bus brought and this one did not |
| `rx.differing` | Copies with other bytes than the rest. Two nodes share a node id, or a controller is faulty |
| `rx.late` | Frames that came after a later frame of the same sender, and are lost |

## What it costs

| What | Cost |
|---|---|
| Two buses instead of one, on a Cortex-M0+ at `fw-z` | 13.1 KB of flash and 1.3 KB of RAM |
| One bus, without redundant CAN | Nothing |
| A frame on the bus | No byte more |

The measured program sends and receives frames. It does not include the queues of a driver.

Every frame is handled once per bus, so a node spends about twice the time on each frame with two buses. A small core
therefore manages a clearly lower call rate than on one bus, as the measurement below shows.

## What was measured

Two boards on two buses made calls while the first bus was shorted for some seconds. The test ran on classic CAN at
500 kbit/s and on CAN FD at 500 kbit/s and 2 Mbit/s. No call failed, and nothing ran twice. On CAN FD, the longest gap
between two answers was 11 ms.

On CAN FD, between an STM32G0B1 and an STM32H725, a node makes about 750 calls a second on two buses, against 1160
on one.

## What was checked with a model

Some orders of events are too rare for a test on boards. A [model of the sender, the buses, and the
receiver](https://github.com/vhrdtech/wire_weaver/tree/master/models/redundant_can) therefore has the same rules in
TLA+, a language for such models. A program tries every order of events for a few frames, and looks for one that breaks
a promise. While one bus works all the time and another one goes bus-off once, it finds none for these promises:

- Every message and every [stop](can_stop.md) arrives, and only once.
- The value of a [slot](time_triggered.md) arrives at most once, and never after a newer value. No bus starts to send it
  after its block.
- Messages of one priority arrive in their order, and so do stops.
- No other ordinary frame comes into a split message. A stop or a slot value may.
- A stop or a slot value that was received goes before ordinary frames.

This holds for the small cases in the model: two or three buses, one sender, at most seven frames, and receive queues
that never overflow. The model's page lists each case, and the limits that it takes over from this page. It is written
by hand beside the Rust code, so it checks the rules and not the code itself.

## What it can't do

- A break can hide from the sender. A third node may acknowledge on bus 1 while the receiver is cut off from it. The
  copy on bus 2 arrives, so nothing is lost unless bus 2 fails too.
- A bus that other nodes overload for longer than a window counts as stuck, and its frames are taken back while another
  bus still sends them. When that last other bus breaks before it sent them all, the rest is lost.
- A driver of your own needs `CanQueue::cancel_all_but`. Without it, a bus that is behind gives up all of its frames
  when the other bus breaks, also those that neither bus sent.
- One receiver alone can miss a frame on the bus that is ahead. The late copy is dropped and counted only when a later
  frame of the same priority was passed on. After a later frame of another priority it is passed on, and it can then end
  a split message for a receiver that has one class for both priorities.
- A session survives as long as one bus works. With all of them gone, the caller cannot know whether a call without an
  answer ran.
- Two time leaders of the same quality on different buses, each with its own source of time, both stay. The two
  times differ by what the two sources do.
- Only the async server and client of `ww_device` run on it, not the blocking server.
- With two buses, or without voting, the first copy is passed on, also when the copies differ.
- A sender with a wrong program sends the same wrong frame on every bus. Redundant CAN protects against broken buses,
  not against broken nodes.
