---
level: advanced
---

# When settings are written

Every write to flash costs something: it wears the flash, it takes time, and sooner or later it makes the store erase
a page. A device should therefore write a group only when the group changed, and not on every step of a value that
is still moving. It should also write at once when a host waits for the answer and expects the value to survive a
power cut. This page shows both, and the factory reset, on the settings example of [The settings
store](settings_store.md).

## A change only touches RAM

`Settings::set` takes the time in milliseconds and a closure that changes the value in RAM. It returns whether
anything changed, and a change starts the group's [[debounce]]. The `changed_` [[handlers]] of the example call it, as
[Settings that survive a reboot](../basic/settings.md#keeping-the-values-on-the-device) shows. The clock may be any
millisecond clock that only counts up, such as the time since boot.

Nothing reaches the flash yet. A value set and set back before the next write costs nothing, and so does setting a
value to what it already is.

## Writing when the value settles

The [[debounce]] decides when a changed group is written. A [`ww_settings::Debounce`] has two times:

- `quiet_ms`, 1 second by default: the group is written once it was left alone this long.
- `max_ms`, 10 seconds by default: the group is written this long after the first change not written yet, even if
  it keeps changing.

Take a slider that someone drags in a GUI for a minute. It is written once every 10 seconds while it moves, and a
last time a second after it stops. `Settings::due_at()` says when the next write is due, or `None` when nothing waits.
`Settings::persist_if_due(store, now)` writes if that time has passed.

The main loop asks for the write, also while no host is connected. A change made just before the host left must
still reach the flash. The Nucleo firmware checks every 50 ms:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/settings.rs:persist"
```

`persist_if_due` returns `Ok(None)` while nothing is due. When a write was due, it returns what the write did.
`Persisted::Written` comes with counts of what the record holds. `Persisted::Unchanged` means that the record would be
the same bytes as the stored one, so nothing was written.

After a write, the firmware also calls `Store::maintain()`,
which erases ahead of time the page the store will need next. [Flash for the store](settings_flash.md#what-an-erase-stalls)
explains why.

A loop without a periodic tick can sleep until `due_at()` instead, and wake for the next [[request]] or the due time,
whichever comes first.

## Writing before a reply

Some changes must be in flash before the device answers. A device that confirms a new name to a host promises that
the name survives a power cut from then on. `Settings::persist` writes at once, if the record changed: once it
returns `Ok`, the value is in flash. On an error the value stays changed in RAM and the stored record is the one
before.

`persist` waits for the flash, so it belongs in an `async` [[handler]], or in a [[method]] that answers later (a
[[deferred method]], as in [Methods in depth](../api/methods.md)). The factory reset of the example is such a write.

## A factory reset

`Settings::reset_to_defaults(now)` puts every field of the group back to its default. It also forgets what the
stored record held beyond the running firmware's fields. Those are the slots of a newer firmware, and a record the
firmware could not read. The next `persist` writes a record with no field in it. Other keys are not touched, so the factory
group survives the reset of the user group.

The example's device resets the user group, writes it before it returns, and serves the defaults from then on:

```rust
--8<-- "examples/settings/src/lib.rs:factory_reset"
```

The test writes the factory group as a production station would, and sets a user setting. It then boots the device,
resets it, and loads both groups on the next boot:

```text
--8<-- "docs/generated/settings/factory_reset.txt"
```

After the reset, the user group's record is stored but empty: every field is at its default. The factory group still
holds its three fields.

## A write that doesn't finish

A write can stop half way for reasons other than a power cut. A `select!` with a timeout drops the `persist` future
when the timeout fires first, and the flash operation stops wherever it was. The store treats that as a power cut at
that point: the previous record stays current, and the next write goes on from there. The same holds for
`Store::maintain()`.

A record larger than `N` bytes fails with `Error::TooBig` and writes nothing. A store whose page can't hold the
current records of all keys fails with `StoreError::Full`, and what is stored stays readable. [Flash for the
store](settings_flash.md) says how to size the pages so that this never happens.

## Where to go next

- [What the store writes](settings_records.md): the bytes behind `Persisted::Written`, and where they go in flash.
