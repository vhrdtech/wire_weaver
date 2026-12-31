---
level: advanced
---

# The device's side of observing

[Watching a value](../basic/observing.md#what-the-device-does) gave the thermometer the three things [[observing]] needs
on a device. They are an `ObserveState`, a call to `poll_properties`, and `mark_changed_<name>()` where the device
changes a value by itself. This chapter looks at each of them more closely: what the state holds and when the device has to wake up. It also
shows how a value changed in an interrupt or another task reaches [[observers]].

The chapter uses two devices. The motor controller of [Observing a whole level](observe_levels.md) runs in
[`examples/motor_demo/src/device.rs`], and the thermometer's [[event]] loop in
[`examples/thermometer_device/src/lib.rs`] shows a device that sleeps between its deadlines.

## The state

The generated code keeps what hosts [[observe]] in an `ObserveState`, one per [[server]]. It holds a table per [[trait level]]
with `+observe` [[properties]], sized at compile time by the number of properties. Each entry has the property's mode,
its deadline and its changed mark, and each level has its [[token bucket]] from [Budgets](observe_budget.md).

The server hands the state to the generated code through a [[handler]]:

```rust
--8<-- "examples/motor_demo/src/device.rs:observe_state"
```

`ObserveState::new(limits)` builds it with the device's `ObserveLimits`. The motor demo's state also holds the
[[batches]] of its `+batched` properties, which [Every sample](every_sample.md) explains. On a microcontroller the state
belongs in a `static`, built in place with `ObserveState::init`: [Sampling in an
interrupt](observe_cells.md#on-a-microcontroller) shows how. `ww api scaffold` prints the field and the handler for
an API.

The table's code is the same for every level, and so is the loop that sends. The generated code adds per property
only the read of its value. A firmware therefore carries the observe algorithm once, however many levels its
API has.

## Marking changes

An `on_change` [[property]] goes out once it is marked changed. A write from a host marks it by itself: the generated
code marks the property after a `set_<name>` [[handler]] returns `SetResult::Set`. A setter that forgets the mark can't
hide a write from [[observers]], and a second mark is the same as one.

A value the device changes by itself needs `mark_changed_<name>()`, generated for every `+observe` property. The
motor demo marks every value of a tier that ran in this PWM period:

```rust
--8<-- "examples/motor_demo/src/device.rs:mark"
```

`mark_foc()` and its siblings compare each new value with the last one and mark only the values that changed. A
current measured in milliamperes then counts as changed only when it moves by a milliampere, so noise below the
resolution costs nothing.

## Sending

`poll_properties` sends what is due. It reads each due [[property]] through its read [[handler]], writes the level's
update, and sends it. The motor demo calls it after every PWM period, with the device's time in microseconds:

```rust
--8<-- "examples/motor_demo/src/device.rs:poll"
```

`buf` holds one update and must be as big as the biggest update the link carries, and no bigger. A value longer than
the link takes is dropped and counts as missed. A read handler that fails skips that send. A value without a size bound, a string for example, is read twice: once to measure it and once to write
it.

## Waking only when something is due

The motor demo polls every PWM period because it steps its simulation then anyway. A device that sleeps between
its own deadlines shouldn't wake up to find nothing due. `ObserveState::next_wake(now_us)` says when
`poll_properties` next has something to do, or `None` when nothing will come due without a change.

The thermometer adds that time to its own deadlines and sleeps until the earliest:

```rust
--8<-- "examples/thermometer_device/src/lib.rs:next_wake"
```

Its loop waits for a [[request]] or that time, whichever comes first:

```rust
--8<-- "examples/thermometer_device/src/lib.rs:serve"
```

`Server::wait_until(at)` is `wait()` that also returns when `at` comes, on the [[server]]'s own clock. `ready.is_due()`
tells the two apart. Polling only at these times sends the same updates at the same times as polling every
microsecond; a test in `ww_stream` checks exactly that.

`next_wake` covers every reason to wake:

- the periodic grid;
- `min` after a [[property]] was marked, and `max` of a heartbeat;
- a property just [[observed]] or left out of the last update;
- a level waiting for its bucket to fill;
- an update the link did not take, for example while it is down. The newest values go with the next try, 10 ms later.
  The pause doubles after each refused try, up to 1 s.

When a host connects again, call `ObserveState::link_up()`: the values go out at once, without the rest of the pause.
An `Observe` request does the same.

A change made by a [[handler]] needs nothing more: the handler runs in the server's task, and the next `next_wake`
sees it.

## Changes from another task or an interrupt

A value measured in an interrupt or another task can't call `mark_changed_<name>()`, which needs the [[server]]. For
those, the generated code has `ObserveSignal`: a `static` with a bit per [[property]] and a waker, which any task or
interrupt marks without a lock.

```rust
--8<-- "tests/observe/src/lib.rs:signal"
```

The server's state takes the signal once:

```rust
--8<-- "tests/observe/src/lib.rs:with_signal"
```

Another thread then stores the new value where the read [[handler]] finds it, and marks it changed:

```rust
--8<-- "tests/observe/src/lib.rs:mark"
```

The server's task sleeps until `next_wake` or until the signal wakes it:

```rust
--8<-- "tests/observe/src/lib.rs:wait"
```

A mark sets its bit and a flag, then wakes the task. `wait()` registers the task before it takes the flag, so a mark
that comes between the last `next_wake` and the sleep makes `wait()` return at once. `SIGNAL.wake()` wakes the task
for anything else, such as a deferred answer to send. The test `event_driven_change_from_another_task` in
[`tests/observe/src/lib.rs`] checks that such a change goes out at once.

The properties of an element in a [[resource]] [[array]] have no bit in `ObserveSignal` yet (SRV-59): mark them through the
server.

## When the link goes down

[[Observing]] stays set while the link is down, so a short drop doesn't lose the host's [[request]]. `ObserveState::reset()`
stops everything, for example when a new host connects. A host that reconnects asks again in any case, as
[Observing a whole level](observe_levels.md#when-the-link-goes-down) explains.

## Leaving properties out

An API says which [[properties]] can be [[observed]], and a firmware may observe fewer. Most often a trait from another
crate gained [`+observe`](../evolution/rules_api.md#streams-and-properties) on a property, and the firmware has no reason to
send its changes. `not_observed` in the server's `ww_codegen!` names what this firmware leaves out. This device has two
levels that a program can arm, and it doesn't send who has the second one:

```rust
--8<-- "tests/python_module/examples/arming_pytest_device.rs:not_observed"
```

A name is a property's path from the API root, without [[array]] indices, or the path of a trait item, which stands for all
properties below it. A name without an observed property is a compile error that lists the ones there are.

A property left out has no slot in `ObserveState`, no `mark_changed_<name>()` and no code that sends it. When none is
left, the server needs neither `observe_state()` nor `poll_properties`, and no observe code is linked. Reads and writes
stay, and so do the [[introspection]] data and the API hash. A host that asks to [[observe]] the property is refused with
`NotObservable`, as by [an older device](observe_budget.md#asking-for-too-much).

A server without `observe_state()` doesn't compile while its API has properties to observe, and the error names both
ways out. `ww api scaffold --not-observed output.arming` prints a server that leaves them out.

## What observing costs a firmware without it

Nothing to speak of. Codegen emits the code that decodes an [[observe]] [[request]] and writes updates only for an API
with `+observe` [[properties]]. The [[server]] writes each kind of [[event]] it sends in place. Take the smallest
server on a Cortex-M0+, with one [[method]] and no `+observe`, built at `opt-level = "z"`. Leaving that code out
brings it from 26.3 KB to 14.5 KB of flash, as
[the flash budget](../nomicon/flash_left_out.md#observe-left-out-srv-54) measures.

## Where to go next

- [Observing elements of an array](observe_arrays.md): a level for each element of a [[resource]] [[array]].
- [Every sample](every_sample.md): every value a device takes, not only the latest.
