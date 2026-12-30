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
| Buses | Delays while other nodes keep a bus busy, a bus-off, a break where nobody acknowledges, a frame that only the receiver misses, and a frame that a bus brings twice |
| Receiver | `RedundantRx`: the look at one bus after the other, `choose`, and the second look. `CopyMatcher`: the window for copies, late frames, and gaps |

`RedundantCan.tla` has the rules and the properties. `MC.tla` has the sequences of frames that a configuration sends.

Time runs in ticks. One tick is the time of the shortest frame, and a bus sends at most one frame in a tick. The
transfer count wraps after 6 frames instead of 64. The copy window follows from it by the same formula, so it is 2
ticks instead of 31 frames. The numbers of windows that a sender waits for a stuck or a busy bus are smaller too.

An interrupt brings the received frames to the queues up to one tick late, and for all buses at once.

## The properties

| Name | Meaning |
|---|---|
| `DeliveredOnce` | No message is delivered twice |
| `NothingLost` | No message is lost while bus `Good` works all the time |
| `InOrder` | Frames of one priority arrive in their order |
| `SplitWhole` | No other frame comes between two frames of a split message |

Two limits are part of the model, so that the properties stay exact:

- **The receiver alone misses a frame** on the bus that is ahead, and gets a later frame of the same priority there.
  The late copy from another bus is dropped. The variable `excused` holds such frames, and only those. When the later
  frame has another priority, the copy is passed on, but out of its place, so it may interrupt a split message. The
  variable `strays` holds these frames, and `SplitWhole` leaves out only them. The receiver cannot tell this case: a frame of
  another priority may also have been sent in another order on that bus, and dropping it would lose a message.
- **The good bus counts as stuck or as silent,** because other nodes keep it busy for longer than a window. The
  sender then takes frames back there, or lets another bus overtake it. The variable `overloaded` says that this
  happened, and `NothingLost` promises nothing after it. The other three properties still hold.

A sender may see an error in the last bit of a frame that the receiver accepted, and then the frame arrives twice. When
its copy is later than two windows, the merge passes it on again. `RxCounts`, the next layer, drops it, because it has
the last count and the same bytes. The property `RepeatsAreSeen` checks that no other frame comes in between.

## The faults

Each fix is a constant. With the constant off, TLC finds the fault again. This model found the last two.

| Constant | Fix | Configuration | What happens without it |
|---|---|---|---|
| `LookAgain` | `82d5d65a2` | `fault_look_again` | Bus 1 is found empty. One interrupt then brings frame 2 on bus 1 and frame 3 on both. Bus 2 shows frame 3, which passes, and frame 2 is late and lost |
| `OlderFirst` | `eb4976844` | `fault_older_first` | A frame that follows its own priority passes an older frame of another priority, which later interrupts a split message |
| `ByClock` | `b1beac630` | `fault_by_clock` | The same, for frames in a block of a schedule: without the block, all of them have the same time |
| `CountAtOff` | `016d8d9e7` | `fault_count_at_off` | Bus 2 sends a frame and goes bus-off before the sender looks. The copy waits on bus 1, comes after the receiver forgot the frame, and is delivered again |
| `OldestOfAll` | `afc76e871` | `fault_oldest_of_all` | A frame that follows its priority passes an older one after a gap, such as the first frame of a priority that was silent. The older one then interrupts a split message |
| `LookAlways` | `afc76e871` | `fault_look_always` | The second look came only before a frame after a gap. A frame that follows its priority passes while an interrupt brings an older one of another priority |

## What the model leaves out

- The Rust code itself. The model has its rules, written a second time by hand.
- The time that interrupts take, beyond the one tick above, and the locks between two buses in one look of the sender.
- A receive queue that is full.
- Stops and slots, which pass other frames, and `Majority` voting.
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

A `fault_*` configuration has to break its property, so it needs the exit code 12 of TLC as a second argument. The
counterexample is in `target/tla/<name>.log`.

TLC runs with two workers and 2 GB of memory, and keeps the rest of its states on disk. A larger share is a setting:
`just tla_heap=4g model-redundant-can-one large_slow`.

## Configurations and results

The times are from a PC that other work used as well. The number of distinct states varies slightly between runs.

The everyday configurations hold all four properties. Together with the faults below they take about 8 minutes.

| Configuration | Frames sent | Faults and delays | Distinct states | Time |
|---|---|---|---|---|
| `two_buses_off` | 3 | One bus-off | 147,893 | 12 s |
| `two_buses_split` | 4, two of them one split message | One bus-off, a receiver up to 3 ticks late | 703,871 | 55 s |
| `two_buses_block` | 4, two of them one split message | One tick of delay, a block of 2 ticks | 1,104,833 | 1 min 48 s |
| `two_buses_slow` | 2 | One bus-off, 6 ticks of delay | 1,144,684 | 1 min 14 s |
| `two_buses_breaks` | 3 | One break, one frame that the receiver misses | 307,923 | 24 s |
| `two_buses_wrap` | 7, so that a count comes again | None | 236,297 | 38 s |
| `three_buses` | 2 | One bus-off | 422,454 | 52 s |

A fault configuration ends at the first counterexample, and has one fix off.

| Configuration | Property that breaks | Distinct states | Time |
|---|---|---|---|
| `fault_look_again` | `NothingLost` | 53,737 | 6 s |
| `fault_older_first` | `SplitWhole` | 226,630 | 22 s |
| `fault_by_clock` | `SplitWhole` | 200,742 | 22 s |
| `fault_count_at_off` | `DeliveredOnce` | 49,936 | 5 s |
| `fault_oldest_of_all` | `SplitWhole` | 259,744 | 25 s |
| `fault_look_always` | `SplitWhole` | 293,614 | 29 s |

The large configurations are for a change of the rules. They pass as well, but `just model-redundant-can` leaves them
out.

| Configuration | Frames sent | Faults and delays | Distinct states | Time |
|---|---|---|---|---|
| `large_split` | 4, two of them one split message, in two orders | One bus-off, 1 tick of delay, a receiver up to 3 ticks late | 9,143,773 | 18 min 12 s |
| `large_three` | 4, two of them one split message, on 3 buses | One bus-off | 9,962,189 | 24 min 11 s |
| `large_block` | 4, two of them one split message | One bus-off, a block of 2 ticks | 4,241,899 | 8 min 58 s |
| `large_twice` | 2 | One bus-off, 5 ticks of delay, one frame that arrives twice | 3,064,764 | 4 min 43 s |
| `large_all_fail` | 2 | One bus-off and one break on any bus, 1 tick of delay | 1,797,864 | 2 min 38 s |
| `large_wrap` | 7, so that a count comes again | One bus-off | 3,280,317 | 8 min 32 s |
| `large_slow` | 3 | One bus-off, 2 ticks of delay, one frame that the receiver misses | 5,203,890 | 9 min 8 s |

`large_twice` checks `RepeatsAreSeen` instead of `DeliveredOnce`. `large_all_fail` has no bus that works all the time, so
it leaves out `NothingLost`.

One more run, with three workers and 6 GB of memory, sent 3 frames on 3 buses with one bus-off. It passed with 2,584,469
distinct states.
