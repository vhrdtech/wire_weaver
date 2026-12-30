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

RESULTS
