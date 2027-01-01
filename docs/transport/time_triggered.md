---
level: advanced
---

# Time-triggered CAN

On CAN, a frame waits while another frame is on the wire, and the identifier decides which frame goes next. The moment a
value arrives therefore changes with the traffic. A schedule gives each published value of each node a slot, a set moment
in a cycle that repeats. A control loop then gets every value at the same point of each cycle.

The cycle is counted in the [time of the bus](can.md#the-time-of-the-bus). Before the first slot, every node takes its
waiting frames back from its controller, so that they cannot delay a slot
([Holding frames back for a schedule](can.md#holding-frames-back-for-a-schedule)). Outside the slots the bus works as
before.

## How to write a schedule

A `schedule!` line in the [bus API](../api/chorus.md#the-bus-api) lists what the nodes send in every cycle:

```rust
--8<-- "tests/chorus_bus_api/src/lib.rs:bus"
```

Every joint of the four legs and of the spine sends its angle once in 10 ms. The bus runs at 500 kbit/s with a data phase
of 2 Mbit/s or faster. [A schedule of slots](../api/chorus.md#a-schedule-of-slots) tells how the slots are ordered, how
long each part of a cycle is, and what stops the build.

## How to look at the cycle

[`ww bus schedule`](../reference/cli/bus.md#ww-bus-schedule) draws the cycle of a bus API before any board exists. With
`--can`, it also compares each node's table with the one of the bus API.
[`ww bus budget`](../reference/cli/bus.md#ww-bus-budget) counts the publications of the schedule in the load of the bus.

## Firmware

A firmware makes a `static` for the clock, for the value of each scheduled property, and for the schedule:

```rust
--8<-- "tests/can_schedule_tools/src/firmware.rs:statics"
```

It tells the schedule the bit rates of the bus, and it sets each value before the frame of its slot is prepared:

```rust
--8<-- "tests/can_schedule_tools/src/firmware.rs:values"
```

The server gets the schedule with `with_schedule`, and a timer interrupt sends the frames. On STM32, that interrupt
needs a priority below the stop's, at least that of FDCAN interrupt line 0, and above all others. The docs of
`McanSlotTimer` have the table.
[Sending in the slots](../api/chorus.md#sending-in-the-slots) describes each part.

The interrupt gives a slot's frame to the controller 300 µs before the slot, and at the slot it only starts the frame. The
time it takes to fill a frame therefore doesn't delay the slot. `SlotInterrupt::with_lead` sets another lead. It has to be
longer than everything that can delay the interrupt, and the time to prepare the frame on all buses. A preparation that
isn't over in time delays its own slot, and each bus makes it longer. It also takes longer when a frame of the node ended
shortly before, because the interrupt then reads what became of that one first.

At the start of the block the interrupt takes the waiting frames back one at a time, and gives way to other interrupts
and tasks after each. A task that sets a slot's value then still runs in time. On each bus, the frame whose place the next
slot needs comes back first, as soon as the controller has given all of them up. When a slot is to be prepared before that,
only this frame comes back before it. The others follow later, so the preparation takes as long with a full controller as
with one waiting frame.

On several buses the interrupt finishes one after the other. With the start by hardware, each bus gets its slot armed before
the frames of the next one are moved. So only the last bus waits for the whole preparation.

`SlotInterrupt::with_start` makes the slots more exact. The interrupt then comes a little before each slot, by
`wake_ahead`, and waits in it for the moment to start the frame, which is `start_ahead` before the slot. Measure
`start_ahead` on your chip: run with 0 first, and take the smallest distance between a frame and its slot.

A value that you set after the preparation goes out in the next cycle. `Slot::before` therefore counts from the
preparation, and the node judges the age of a value at that moment. A value on the bus is older by the lead.

Two slots of one node can be closer together than the lead. The interrupt then prepares the second frame right after it
started the first one. That frame is late when the time between the two slots is too short to prepare it.

Nothing is prepared while the probe that measures [how long frames wait](can.md#how-long-frames-wait) is on. Each slot's
frame is then written at its slot, so it starts as late as an unprepared frame takes.

A node that receives slots needs room for them until its server reads them. The
[receive queue](can.md#requests-in-flight-per-node) of the STM32 driver keeps places for them.

The frame still starts some time after the timer's match, because the way into the interrupt and to the controller takes
time. `SlotInterrupt::with_start` makes up for that. Its `SlotStart` has two times:

- `wake_ahead`: the interrupt comes this much before the slot and then waits. It has to be longer than the way to the
  driver.
- `start_ahead`: the wait ends this much before the slot, for the way from the driver to the bus. Measure with 0 first: the
  smallest distance of a frame from its slot is the value to take.

With the feature `slot-servo` of `ww_device` you don't have to measure `start_ahead`, see
[the start that sets itself](#the-start-that-sets-itself).

For each slot of the node, the CPU spends up to `wake_ahead` in the interrupt. Only more urgent interrupts, such as the one
for a stop, run in that time.

## The start that sets itself

The time from the driver to the bus differs between chips, clock speeds and builds of a firmware. The feature `slot-servo`
of `ww_device` measures it while the node runs. It is off by default, and the interrupt is then the same as without it.

The controller stamps the frame of each slot when it starts on the wire. Before the interrupt prepares the next frame, it
reads that stamp and compares it with the time at which it told the driver. For each bus it keeps a start offset of its own:

- **Up:** when 32 slots in a row all took longer than the offset, it grows by 1 µs. The shortest of them counts. A longer
  one waited for a frame of another node or behind an interrupt, and says nothing of the board.
- **Down:** when a slot took less than the offset, the offset drops to that time at once. The frame would start before its
  slot otherwise.
- **Limits:** the offset is never above `wake_ahead`. A frame that took longer than `wake_ahead` waited for the bus, so the
  32 slots start again after it. A slot whose interrupt came too late to wait doesn't count for a step up.
- **Close slots:** the stamp is there when the frame has ended, and the node may prepare its next slot before that. The
  interrupt then reads the stamp one step later. For that, a driver keeps the stamps of the last two slots on each bus.

On several buses, one wait serves all of them, and the interrupt tells one controller after the other. It goes by the
smallest offset, so that no bus starts before the slot. The later buses stay behind the first one by the time between the
requests.

`start_ahead` is the offset to begin with. 0 is a good value: 12 µs take 384 slots then, which is about 4 s with one slot in
a period of 10 ms. A bus whose driver gives no timestamps keeps `start_ahead`, and so it limits the other buses too.
`Schedule::start_ahead_on` returns the present offset of a bus.

The feature needs `SlotInterrupt::with_start` with a `wake_ahead` that is longer than the way into the interrupt and the
offset together. On STM32, turn on the feature `slot-servo` of `wire_weaver_can_mcan`, and call `McanCan::with_timestamps`.
A driver of your own implements `CanHold::take_slot_start` and sets `CanHold::STAMPS_SLOTS`.

## The start by hardware

With the interrupt, a frame starts late when a more urgent interrupt or a critical section of the firmware keeps the CPU at
that moment. A timer and DMA can start it instead. The match of the timer has the DMA write the request of the prepared
frame into the controller, whatever the CPU does then. Nothing changes on the bus: nodes with and without it share one.

On the STM32G0B1 and the STM32H725, this is the default of `wire_weaver_can_mcan`: its feature `slot-timer` includes it.
Each controller needs a channel of TIM3 beside the one of the interrupt, and a channel of DMA1. A firmware that needs them
for something else leaves out `with_slot_dma`, and the interrupt starts its frames. With the feature `slot-interrupt` in
place of `slot-timer`, the code for the DMA is left out too:

```rust
--8<-- "mcu/wire_weaver_can_mcan/hil_slots/src/slot_dma.rs:slot_dma"
```

- **Memory:** the DMA reads the request from `SlotDmaWords`. On the STM32H725, DMA1 doesn't reach the DTCM at
  `0x2000_0000`. When the RAM of your firmware is there, put this `static` into the AXI SRAM. `slot_dma` checks the
  address and panics when it is wrong. With the data cache on, call `slot_dma` before you turn the cache on.
- **Start offset:** the driver knows the 2 µs from the match to the start of the frame, `CanHold::ARMED_AHEAD`. Set
  `start_ahead` as without this feature, as it is for the frames that the interrupt starts. With `slot-servo`, each bus
  has one offset for the hardware and one for the interrupt.
- **The controller** gets the result with `McanCan::with_slot_dma`, before it is split.
- **The interrupt** comes a few µs after the start and doesn't wait. It enters the frame among those of the controller and
  counts it. A frame that the hardware started is never `late`.
- **Two slots close together:** what became of the first frame is counted after the second one was prepared, when there is
  no time for both before. A stop near them may then count as beside both. With a buffer for the stop, a frame can't be
  armed before the one in front of it has ended. The driver does it at that moment by itself.
- **When the hardware didn't start the frame**, the interrupt does so at once, and the time decides whether it was `late`.
  This happens on a bus without such hardware, when the frame was prepared too late, or when something else needed the
  queue of the controller.
- **A stop** doesn't wait for the slot. It stops the DMA first, and is queued in the same critical section. When the DMA had
  written just before, the stop goes out behind that frame. Otherwise the frame of the slot is prepared again after the
  stop, and the hardware starts it if there is time left.
- **The end of a block, a bus-off and a change of the configuration** stop the DMA before anything else.

A node that loses its node id between the preparation and the slot may still send that one frame, if the controller isn't
reconfigured before. It counts as `sent`.

In a loopback on both chips, 500 of 500 frames started 2 µs after the match, against 4 to 11 µs when the CPU starts them.

Two boards then ran for a minute on two full buses, each with two slots in a cycle. The table has the share of the slots
that started -1 to 4 µs after their time, on the worst slot of each bus. With the interrupt, the slots of the second bus
started 10 to 30 µs late.

| Board | Bus | Start by interrupt | Start by hardware |
|---|---|---|---|
| STM32G0B1 | first | 95 % | 97 % |
| STM32G0B1 | second | none | 96 % |
| STM32H725 | first | 98 % | 98 % |
| STM32H725 | second | none | 97 % |

In another run the first bus was shorted six times for 20 to 80 ms. No stop was lost, no frame was sent twice, and the
slots of the first bus started by hardware again after each bus-off.

The STM32G0B1 has little time to spare there. Its slots are 460 µs apart, and in a build with a trace, which takes more
CPU time, the second one was 140 µs late on the second bus. In the firmware of this test the feature takes 8 to 10 KB
of flash and 0.2 KB of RAM.

A driver of your own implements `CanHold::arm_slot` and `CanHold::is_slot_started`, and sets `CanHold::ARMS_SLOTS`. With
`ww_device::can::hold::Hold` it implements `arm`, `armed_started` and `call_off` of `TakeBack`. `arm` answers
`Arming::Later` when another frame is in the way.

## Several buses

A node on [redundant buses](redundant_can.md) sends each slot on every bus. It makes its `RedundantCan` with
`with_slots`, and `&RedundantCan` is the hold of the timer interrupt. A broken bus drops the slot's frame at the end of
the block at the latest, so nothing piles up. On STM32, each controller is split with `Buses::Several`.

A block can be longer than the [copy window](redundant_can.md#how-copies-are-told-apart). The node therefore does not
count the time of a block when it decides that a bus is stuck or that a copy is too old. It does so also while it doesn't
use its slots, as long as its clock has the bus's time.

A receiver without the schedule or without a clock, such as a PC, learns the length of the blocks from the bus. It then takes
no copy that a block held back for a new frame. See
[Copies that a schedule holds back](redundant_can.md#copies-that-a-schedule-holds-back) for the limits.

After a restart, the first frame of a node can be lost when one with the same transfer count came less than two copy
windows before. The time of a block doesn't count there either, so by the clock this lasts longer by each block. It
applies to a stop too.

## What a node does without a clock

A node sends in its slots only when it is sure to meet them. If it is not, the server publishes the same values as
ordinary messages, once in each period. `Schedule::sending` tells which of the two it is, and why:

* the node's clock doesn't have the bus's time, or may be more than 20 µs off;
* a bit rate is below `at_least`, or the CAN FD frames don't switch to the data bit rate. The firmware tells both with
  `Schedule::set_bus`, at the start and after each change of the bit rate;
* the node has no node id, or more slots than its `Schedule` has room for.

A node that just started keeps these values back until it has the bus's time, for 2 s at most. It doesn't know the blocks
before that, and its messages would delay the slots of others and fill their controllers. A firmware that sends much by
itself asks `Schedule::is_joining` and waits too. Stops, heartbeats, the time sync and answers go out at once. When the clock
takes a node out of its slots later, no value is kept back. `is_joining` then tells the firmware to wait for 5 s at most.

Without a time leader, the nodes stay in their slots by their own clocks for up to 10 s. A standby takes over within 3.3 s.

The clock's bound also covers a change of the time leader. When the new leader has another time, all nodes leave their
slots until they have followed it. A leader that restarts among running nodes also waits for them before it uses its slots.

A node with a [limit on time steps](can.md#whose-time-a-node-takes) leaves its slots while it refuses the leader's time,
because the others may go by it. After a takeover from a leader that went, and after the node was away, it takes any time and
returns to its slots as without a limit.

A node with a better time of its own, from a sync line or a host, sends in its slots by the bus's time until it takes over.
Then it waits for 3.2 s until the others have its time, with the default period of the time sync.

Receivers never see an older value of a property after a newer one. When a node changes to its slots, it drops the ordinary
messages of scheduled properties that still wait in the controller. A dropped value is not sent again. All other messages
stay.

A node that loses its node id stops its slots in the same step. Only a frame that the controller already has can still go
out.

The node that gives the bus its time queues no sync from shortly before a hold until the end of the block. A sync that
still waits in the controller by then goes out during the hold.

## How to read the counts

`Schedule::stats` counts the frames sent, those that started late, the slots without a new value, and the slots that were
skipped. A slot is skipped when the interrupt comes after the end of the block.

A node shows its schedule to a host when its API mounts `ww_chorus_api::SlotSchedule`:

```rust
--8<-- "crates/protocol/ww_chorus_api/src/schedule.rs:slot_schedule"
```

The handlers return what the schedule holds. These are the ones of a test node of the command:

```rust
--8<-- "tests/can_schedule_tools/src/node.rs:handlers"
```

A firmware that wants counts for each slot makes its schedule a `Schedule<4, EachSlot>` with `Schedule::new_counting`,
and `Schedule::slot_stats` gives them. `ww bus schedule --can can0` shows them for every node:

| Count | What it counts |
|---|---|
| `sent` | Frames given to the driver, which keeps one that finds no room and sends it when there is some |
| `late` | Those among them that a bus of the node was told to send more than 32 µs after the start of the slot, for example because the frame wasn't prepared in time. `Schedule::late_on` counts them for each bus |
| `empty` | Slots left empty: when the frame was to be prepared there was no new value, or it was older than one period |
| `skipped` | Slots not sent: the interrupt came after the end of the block, or the node lost its id or clock or changed its groups in it |
| `not_sent` | Those of `sent` that no bus of the node sent before the block closed |
| `delayed` | Frames that a [stop](can.md#sending-a-stop) of the node may have delayed |

When the interrupt misses several whole cycles, `skipped` counts each slot once for all of them.

The counts wrap. Read them twice and take the difference. The counts `not_sent` and `delayed` of a cycle are added at the
start of the next one.

A node whose table hash differs from the one of the bus API has another schedule, so its slots can collide with the slots
of others. Build all boards from the same bus API.

## How exact a slot is

On a bus where every node keeps to the schedule, a slot's frame starts at most 20 µs before and 52 µs after its time in the
table: 20 µs of clock error, and 32 µs for a late interrupt. These are design limits. A
[stop](can_stop.md) that goes out in a block delays the slots after it on top of them. On several buses, the node tells one controller after the other to send the frame, and does everything else after that. The `late` count goes by the time of each bus. A frame that is sent again after an error can delay the slots
behind it in the same block. A node without the schedule keeps to no hold, and neither does one that doesn't use its slots
at the moment. One of its frames may be on the wire when a slot starts: at 500 kbit/s and 2 Mbit/s that is up to 452 µs
more.

### The smallest error that is possible

With the [start that sets itself](#the-start-that-sets-itself), two steps are left that no start offset can take away:

- **The timestamp** counts whole microseconds, as does the clock of the node. An error below 1 µs can't be seen.
- **The bit time.** A CAN controller changes the bus at the start of its own bit time: "a bit change is expected to occur
  within this time segment", the first time quantum of a bit (RM0444 Rev 6, 36.3.3 "Bit timing", page 1187). At 500 kbit/s
  a bit takes 2 µs. The request comes at any place in it, so the frame starts 0 to 2 µs later than the fastest one.

The offset follows the fastest frame, so 0 to 2 µs after the slot is the best to expect at 500 kbit/s, and 0 to 1 µs at
1 Mbit/s. The stamps can show 1 µs more. The manual doesn't say how an idle controller times the start of a frame, so the
second step is a conclusion from its bit timing, and not a value of the manual. The controller captures the timestamp "on
start of frame reception/transmission" (RM0444 Rev 6, "Timestamp generation", page 1196), so the stamp itself has this delay
in it.

When the bit time and the slots run by the same clock, the place of the request in the bit moves slowly. The offset may
then follow it up for a while, and one frame starts up to 2 µs early before the offset drops again.

## Measured on boards

Two boards, an STM32G0B1 at 64 MHz and an STM32H725 at 128 MHz, ran a schedule on one bus at 500 kbit/s and 2 Mbit/s,
with the bus full. With `with_start`, `wake_ahead` was 40 µs, and `start_ahead` was 12 µs on the STM32G0B1 and 7 µs on
the STM32H725. The table gives how long after their time the slots started:

| Board | With `with_start` | Without it |
|---|---|---|
| STM32G0B1 | 0 to 4 µs for 94 % of the slots | 12 to 15 µs |
| STM32H725 | 0 to 4 µs for 99 % of the slots | 7 to 11 µs |

Both boards also sent a stop every 100 ms. Most of the other slots were late behind one: a stop takes 147 µs of the bus,
and the slots after it in the block wait. Up to 0.5 ms late were slots while the other board didn't use its slots yet and
sent ordinary frames. In a run without stops, with both boards in their slots, nearly all slots started 0 to 4 µs after
their time, and the latest one 102 µs.

With the [start that sets itself](#the-start-that-sets-itself), the same boards began at 0 µs, on one bus and without
stops. The offset settled at the value that was measured by hand, or close to it:

| Board | Offset it settled at | Measured by hand | Start of the slots after their time |
|---|---|---|---|
| STM32G0B1 | 12 µs, after about 5 s | 12 µs | 0 to 4 µs for 99.5 % of the slots |
| STM32H725 | 8 to 9 µs | 7 µs | -1 to 4 µs |

On two redundant buses, the offset of the first bus of the STM32H725 settled at 9 µs, and that of the second one at 19 to
20 µs. The second bus of the STM32G0B1 settled at 23 µs. The smaller offset decides, so 96 to 99 % of the slots started
0 to 4 µs after their time on the first bus, and 10 to 19 µs after it on the second one.

On two redundant buses, the first copy of a slot started 0 to 4 µs after its time for 90 % of the slots of the STM32G0B1
and 94 % of those of the STM32H725. The second bus starts the frame later, by 10 to 25 µs, as one interrupt serves both.
The STM32G0B1 needed a lead of 400 µs with two buses (`SlotInterrupt::with_lead`). In a run of an hour the first bus was
shorted five times for 30 to 80 ms: the second bus carried every slot of that time, and no stop was lost.

A stop reached the function of the other board after these times, which include the 147 µs of the stop's frame at
500 kbit/s and 2 Mbit/s:

| Board | 500 kbit/s and 2 Mbit/s | 1 Mbit/s and 4 Mbit/s |
|---|---|---|
| STM32G0B1 | 171 to 225 µs | 95 to 149 µs |
| STM32H725 | 165 to 214 µs | 89 to 130 µs |

After a short of the bus for 20 to 80 ms, the slots were back within 9 to 39 ms.

## Limits

* A period is at least 1 ms and at most 1 s.
* A scheduled property has a value of a fixed size that fits one frame.
* A `Schedule` has room for 4 slots unless the firmware names more, up to 64.
* On STM32G0 and STM32H7, `wire_weaver_can_mcan` has the hold (feature `hold`) and the slot timer (feature
  `slot-timer`). A test on both chips showed that the TX FIFO is empty at most 4 µs after the last cancelled frame ended,
  and that a cancellation during bus-off ends within 6 µs.
* A schedule is not a safety guarantee: a broken bus carries no slot.
