# The merge of redundant CAN in TLA+

This folder holds a model of how a node on several CAN buses sends each frame on every bus, and how a receiver merges
the copies into one sequence. A model checker, TLC, tries every order of events for a few frames and reports the
shortest sequence that breaks a property. Such orders are rare on real boards and hard to reach with random tests.

[Redundant CAN](../../docs/transport/redundant_can.md) explains the feature itself. When the code and the model differ,
the code is right and the model needs a change.

## What the model covers

| Part | Rules, in the Rust code |
|---|---|
| Sender | `CopySender`: the parts of a bus (full, trial, behind, out), when frames are taken back, and what a bus that joins again gets. `RedundantCan::send`: tries, room in the queue, and the send timeout |
| Stops and slots | `Hold`: a stop goes out before all else, and a frame on the wire ends its attempt first. A slot goes out at its time in the block and is dropped at the end of it. `Hold::limit_stops`: when a bus gives a stop up |
| Buses | Delays while other nodes keep a bus busy, a bus-off, a break where nobody acknowledges, a frame that only the receiver misses, and a frame that a bus brings twice |
| Receiver | `RedundantRx`: the look at one bus after the other, `Fronts` with the first frame of each rank, `choose`, and the second look. `CopyMatcher`: the window for copies, late frames, and gaps |

`RedundantCan.tla` has the rules and the properties. `MC.tla` has the sequences of frames that a configuration sends.

Time runs in ticks. One tick is the time of the shortest frame, and a bus sends at most one frame in a tick. The
transfer count wraps after 6 frames instead of 64. The copy window follows from it by the same formula, so it is 2
ticks instead of 31 frames. The numbers of windows that a sender waits for a stuck or a busy bus are smaller too.

An interrupt brings the received frames to the queues up to one tick late, and for all buses at once.

Every frame has a rank, as in `CopyFrame::rank`: 0 for a stop, 1 for a slot, and 2 for all others, the ordinary frames.
A receive queue hands out the lowest rank first. A stop can be sent at any time, and the constant `Stops` tells how many
are. `SlotAt` has the ticks of the block in which the sender has a slot. The first configurations have neither.

## The properties

| Name | Meaning |
|---|---|
| `DeliveredOnce` | No message is delivered twice |
| `NothingLost` | No message is lost while bus `Good` works all the time |
| `InOrder` | Frames of one priority arrive in their order |
| `SplitWhole` | No other frame comes between two frames of a split message |
| `StopOnce` | No stop is delivered twice |
| `StopArrives` | No stop is lost while bus `Good` works all the time |
| `StopsInOrder` | Stops arrive in the order in which they were sent |
| `UrgentPasses` | The receiver delivers no ordinary frame while it has read a stop or a slot value |
| `SlotOnce` | No slot value is delivered twice |
| `SlotArrives` | No slot value is lost that bus `Good` sent in the block |
| `SlotsInOrder` | No slot value is delivered after a newer one |
| `SlotsInTime` | No slot value is sent after its block. Only an attempt that was on the wire goes on |
| `UrgentInOrder` | Each bus sends stops in their order, and slot values as well |

The first four are about ordinary frames, also while stops and slots pass them. A stop or a slot value between two
frames of a split message is allowed, because it has a class of its own.

Four limits are part of the model, so that the properties stay exact:

- **The receiver alone misses a frame** on the bus that is ahead, and gets a later frame of the same priority there. The
  late copy from another bus is dropped. The variable `excused` holds such frames, and only those. When the later frame
  has another priority, the copy is passed on, but out of its place, so it may interrupt a split message. The variable
  `strays` holds these frames, and `SplitWhole` leaves out only them. The receiver cannot tell this case: a frame of
  another priority may also have been sent in another order on that bus, and dropping it would lose a message.
- **The good bus counts as stuck or as silent,** because other nodes keep it busy for longer than a window. The
  sender then takes frames back there, or lets another bus overtake it. The variable `overloaded` says that this
  happened, and `NothingLost` promises nothing after it. The other properties still hold.
- **A bus drops a slot value** that it could not send before the end of the block. When `Good` drops it, the value is in
  `excused` as well.
- **An older slot value comes after a newer one.** A stop delays value 1 on one bus, and the other bus loses value 1 and
  brings value 2 in the same tick or earlier. Value 1 is then dropped, as
  [the slots promise](../../docs/transport/time_triggered.md), and is in `excused`.

A sender may see an error in the last bit of a frame that the receiver accepted, and then the frame arrives twice. When
its copy is later than two windows, the merge passes it on again. `RxCounts`, the next layer, drops it, because it has
the last count and the same bytes. The property `RepeatsAreSeen` checks that no other frame comes in between.

## The faults

Each fix is a constant. With the constant off, TLC finds the fault again. This model found four of them first:
`OldestOfAll`, `LookAlways`, `ShowsEachRank`, and `StopsWaitAlone`.

| Constant | Fix | Configuration | What happens without it |
|---|---|---|---|
| `LookAgain` | `82d5d65a2` | `fault_look_again` | Bus 1 is found empty. One interrupt then brings frame 2 on bus 1 and frame 3 on both. Bus 2 shows frame 3, which passes, and frame 2 is late and lost |
| `OlderFirst` | `eb4976844` | `fault_older_first` | A frame that follows its own priority passes an older frame of another priority, which later interrupts a split message |
| `ByClock` | `b1beac630` | `fault_by_clock` | The same, for frames in a block of a schedule: without the block, all of them have the same time |
| `CountAtOff` | `016d8d9e7` | `fault_count_at_off` | Bus 2 sends a frame and goes bus-off before the sender looks. The copy waits on bus 1, comes after the receiver forgot the frame, and is delivered again |
| `OldestOfAll` | `afc76e871` | `fault_oldest_of_all` | A frame that follows its priority passes an older one after a gap, such as the first frame of a priority that was silent. The older one then interrupts a split message |
| `LookAlways` | `afc76e871` | `fault_look_always` | The second look came only before a frame after a gap. A frame that follows its priority passes while an interrupt brings an older one of another priority |
| `ShowsEachRank` | `f169949364` | `fault_one_shown` | A bus shows only one frame. Bus 1 shows an ordinary frame, and slot value 1 waits behind it. Bus 2 lost value 1 in a bus-off and shows value 2, which passes. Value 1 is then late and lost |
| `StopsWaitAlone` | `e6658d86d2` | `fault_stops_wait` | Bus 2 is off and keeps two stops that bus 1 delivers. The time after which it gives up the second one starts only when that of the first one is over. Bus 2 comes back and sends the second stop, more than two windows late, so it counts as a new one |
| `UrgentFirst` | `3e56cdac3a` | `fault_urgent_first` | A stop waits in the receiver until an older ordinary frame of another bus was passed on |
| `AgesByRank` | `6a90e06bab` | `fault_ages_by_rank` | A stop passes older ordinary frames in a queue. Its time then makes them late, and they are lost |
| `SlotWaits` | `078c3b66dc` | `fault_slot_waits` | Two stops hold a slot value back, and the next value goes out before it |
| `DropsSlots` | None, a rule of `Hold::close` | `fault_drops_slots` | A slot value goes out after its block |

`fault_urgent_first` and `fault_one_shown` use the receiver from before `f169949364`, which had one place for each bus.

One could also let an ordinary frame go first when a stop or a slot value waits behind it. That saves the slot value,
but it loses an ordinary frame that another bus hides behind a slot value. For that reason each bus shows its first
frame of each rank.

## What the model leaves out

- The Rust code itself. The model has its rules, written a second time by hand.
- The time that interrupts take, beyond the one tick above, and the locks between two buses in one look of the sender.
- A receive queue that is full.
- `Majority` voting, and a driver without `CanRx::next_priority`. Such a driver cannot tell the rank of its next frame,
  so one frame can still hide an older one of another rank.
- Time syncs, a stop that is sent again with the same count, a stop on every bus (`with_stops_on_every_bus`), values
  with an age limit, and `StopReceiver`, which takes a stop in the interrupt.
- A block after the first one, a slot that the hardware starts, and a restart of the sender.
- Received frames without timestamps, and clocks of two controllers that differ.
- More than one sender. Other nodes appear only as delays.
- More frames, faults, and ticks than a configuration has. A result holds for these numbers only.

## Running it

TLC needs `tla2tools.jar` from the releases of [tlaplus/tlaplus](https://github.com/tlaplus/tlaplus/releases) and a Java
runtime of version 11 or later. Put them into `~/.cache/tla` as `tla2tools.jar` and `jre/`, or name another folder in
`TLA_HOME`. Then run all everyday configurations:

```sh
just model-redundant-can
```

Without TLC the recipe prints `skipped: TLC missing`. One configuration alone, here a large one:

```sh
just model-redundant-can-one large_slow
```

A `fault_*` configuration has to break its property, so it needs the exit code of TLC as a second argument. That is
13 for `fault_urgent_first`, whose property is about a step, and 12 for all others. The counterexample is in
`target/tla/<name>.log`.

TLC runs with two workers and 2 GB of memory, and keeps the rest of its states on disk. A larger share is a setting:
`just tla_heap=4g model-redundant-can-one large_slow`.

## Configurations and results

The times are from a PC that other work used as well. The number of distinct states varies slightly between runs. All
configurations search their whole state space, except those of the faults, which end at the first counterexample.

A block is the time in a schedule that a group of nodes has for its slots. In the configurations with slots it is 3
ticks long, and 4 in `large_slots`. The slots of the sender come 1, 2, and 3 ticks after its start, as many as there are
values.

The everyday configurations hold all their properties. Together with the faults below they take about 6 minutes.

| Configuration | Frames sent | Faults and delays | Distinct states | Time |
|---|---|---|---|---|
| `two_buses_off` | 3 | One bus-off | 133,423 | 10 s |
| `two_buses_split` | 4, two of them one split message | One bus-off, a receiver up to 3 ticks late | 667,999 | 49 s |
| `two_buses_breaks` | 3 | One break, one frame that the receiver misses | 278,724 | 22 s |
| `two_buses_wrap` | 7, so that a count comes again | None | 242,083 | 21 s |
| `three_buses` | 2 | One bus-off | 318,209 | 40 s |
| `two_buses_stop` | 1 stop, 1 ordinary frame | One bus-off | 144,284 | 16 s |
| `two_buses_stops` | 2 stops | One bus-off | 51,821 | 5 s |
| `two_buses_slots` | 2 slot values, 1 ordinary frame | One bus-off | 102,629 | 14 s |
| `two_buses_stop_slots` | 1 stop, 2 slot values | One bus-off | 132,914 | 18 s |
| `two_buses_split_slot` | 1 slot value, 1 ordinary frame, then a split message of two | None | 196,674 | 23 s |
| `three_buses_stop` | 1 stop | One bus-off | 23,220 | 5 s |
| `three_buses_slots` | 2 slot values | One bus-off | 11,992 | 3 s |

A fault configuration has the fix of one fault off.

| Configuration | Property that breaks | Distinct states | Time |
|---|---|---|---|
| `fault_look_again` | `NothingLost` | 44,909 | 4 s |
| `fault_older_first` | `SplitWhole` | 226,086 | 18 s |
| `fault_by_clock` | `SplitWhole` | 193,822 | 14 s |
| `fault_count_at_off` | `DeliveredOnce` | 39,924 | 3 s |
| `fault_oldest_of_all` | `SplitWhole` | 233,072 | 15 s |
| `fault_look_always` | `SplitWhole` | 261,928 | 17 s |
| `fault_one_shown` | `SlotArrives` | 24,353 | 3 s |
| `fault_stops_wait` | `StopOnce` | 51,295 | 5 s |
| `fault_ages_by_rank` | `NothingLost` | 124,901 | 14 s |
| `fault_slot_waits` | `UrgentInOrder` | 263,179 | 35 s |
| `fault_drops_slots` | `SlotsInTime` | 533 | Under 1 s |
| `fault_urgent_first` | `UrgentPasses` | 2,035 | Under 1 s |

The other configurations are for a change of the rules. They pass as well, but `just model-redundant-can` leaves them
out. These send ordinary frames only:

| Configuration | Frames sent | Faults and delays | Distinct states | Time |
|---|---|---|---|---|
| `two_buses_block` | 4, two of them one split message | One tick of delay, a block of 2 ticks | 1,036,589 | 1 min 51 s |
| `two_buses_slow` | 2 | One bus-off, 6 ticks of delay | 997,857 | 1 min 27 s |
| `large_split` | 4, two of them one split message, in two orders | One bus-off, 1 tick of delay, a receiver up to 3 ticks late | 9,060,059 | 13 min 48 s |
| `large_three` | 4, two of them one split message, on 3 buses | One bus-off | 9,144,434 | 23 min 44 s |
| `large_block` | 4, two of them one split message | One bus-off, a block of 2 ticks | 3,955,518 | 5 min 39 s |
| `large_twice` | 2 | One bus-off, 5 ticks of delay, one frame that arrives twice | 2,795,374 | 4 min 9 s |
| `large_all_fail` | 2 | One bus-off and one break on any bus, 1 tick of delay | 1,589,774 | 2 min 17 s |
| `large_wrap` | 7, so that a count comes again | One bus-off | 3,258,584 | 5 min 31 s |
| `large_slow` | 3 | One bus-off, 2 ticks of delay, one frame that the receiver misses | 4,717,764 | 7 min 4 s |

`large_twice` checks `RepeatsAreSeen` instead of `DeliveredOnce`. `large_all_fail` has no bus that works all the time,
so it leaves out `NothingLost`.

These send stops and slot values:

| Configuration | Frames sent | Faults and delays | Distinct states | Time |
|---|---|---|---|---|
| `large_stop` | 1 stop, 2 ordinary frames | One bus-off | 1,372,004 | 2 min 20 s |
| `large_slot` | 1 slot value, 2 ordinary frames | One bus-off | 446,789 | 41 s |
| `large_slots` | 3 slot values, 1 ordinary frame | One bus-off, a receiver up to 3 ticks late | 282,061 | 35 s |
| `large_stops_three` | 2 stops on 3 buses | One bus-off | 625,867 | 1 min 29 s |
| `large_slot_three` | 1 slot value, 1 ordinary frame, on 3 buses | One bus-off | 811,925 | 1 min 57 s |
| `large_split_stop` | 1 stop, 1 ordinary frame, then a split message of two | None | 577,176 | 1 min 3 s |
| `large_stop_slot` | 1 stop, 1 slot value, 1 ordinary frame | One bus-off | 2,565,516 | 5 min 6 s |
| `large_stops_slot` | 2 stops, 1 slot value | One bus-off | 1,044,544 | 2 min 14 s |
| `large_stop_slots` | 1 stop, 2 slot values, 1 ordinary frame | One bus-off | 5,450,783 | 13 min 27 s |

No configuration with a stop or a slot has a bus that other nodes keep busy, a break, a frame that the receiver misses,
or more than one bus-off. Those with a split message have no bus-off either.
