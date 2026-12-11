---
level: advanced
---

# Rules for stored settings

A [settings store](../advanced/settings_store.md) keeps a record per group of settings in the device's flash. That record
outlives the firmware that wrote it: an update reads the old firmware's record, and a downgrade reads the new one's.
So a [[settings group]] has to evolve as carefully as an API, with one difference that makes its rules looser.

## Why settings evolve more freely

Each field of a [[settings group]] has a **slot**, a number that stays with it in every firmware. The settings example's
group gives its two fields slots 0 and 1:

```rust
--8<-- "examples/settings_api/src/lib.rs:settings"
```

The store writes each field as a byte blob of its own, tagged with its slot. Any firmware can therefore skip a
slot it doesn't know, wherever that slot sits. A [sparse struct](rules.md#sparse-structs) on the
wire can't do that, since a reader there has to know every slot before the last one.

## Adding and removing fields

**A new field** takes any slot that was never used, also one between older slots. An older record reads it
as its default. An older firmware keeps the field unchanged when it writes its own record.

**A field that goes away** keeps its slot reserved: list the slot in `#[settings(retired(..))]`, and the derive
refuses to give it to another field. A record that still holds the field is read without it, and the slot is dropped
on the next write. A downgrade to a firmware that still has the field then finds it at its default.

**Renaming a field** is fine, since the slot is what is stored. Moving a field to another group is a new field there
and a retired one here. Copying the value over is the firmware's job when it loads the store.

## Changing a field's type

A field's type may change only the way the type itself may evolve: a struct gets fields with defaults appended, an
enum gets variants. An older firmware reads what it knows of the newer value, such as a struct's first fields or an
unknown variant as its catch-all. As long as it doesn't change the field, it writes the newer bytes back unchanged.
If it does change the field, the parts it doesn't know are gone.

Any other type change needs a new slot, with the old one retired. That includes a change of meaning that keeps the
bytes, such as another unit or scale of a [[Fixed]] value. A field of type `MeterWindow` that switched from
milliseconds to microseconds would be read wrongly by every older firmware.

## Changing a default

A stored record holds only the fields that differ from their default. So when a default changes, every device that
never set the field takes the new default. A device whose user set the field to exactly the old default takes it as
well, since its record holds nothing for that field. When that is wrong for your product, give the field a new slot
instead of a new default.

## What the checker enforces

A [[snapshot]] keeps the crate's settings groups: each field with its slot and type, the retired slots and each
default as written. `ww api check`, `ww api save` and the crate's evolution test compare every group with the one of
the same path in the earlier snapshot, slot by slot. A renamed field is the same slot, so the checker only notes the
new name. Take this group as released:

```rust
--8<-- "tests/settings_evolution_api/src/lib.rs:released"
```

A later version renames `dim_after`, doubles its default, raises the name's max length, retires slot 3 and adds a
field on slot 5. Each change keeps the rules above:

```rust
--8<-- "tests/settings_evolution/fixtures/compatible/src/lib.rs:compatible"
```

The checker lists them as compatible changes, and the changed default as a note:

```ww
--8<-- "docs/generated/settings/check_compatible.txt"
```

The checker reports an error for each of these changes:

* a removed field whose slot is not listed in `retired(..)`;
* a new field on a retired slot;
* a retired slot that is no longer retired;
* a slot whose type changed other than the way the type may evolve, such as a lowered max length or another type.

No version bump fixes such an error, because the records already stored stay as they are. The fix is to put the
field back, or to give it a new slot and retire the old one. Here the field on slot 3 was removed without retiring
its slot:

```ww
--8<-- "docs/generated/settings/check_slot_removed.txt"
```

`ww api save` refuses to save the snapshot until the error is fixed; `--force` saves it anyway. A group that is
removed as a whole gets a warning, since its records stay in flash unread.

A crate on `w0`, the [design line](versions.md#w0-the-design-line), can't have settings groups. On `w0` a break
needs no new line, so a record one build stored may be misread by the next. `ww api check` and `ww api save` refuse
such a crate, and `ww_settings` neither stores nor loads its records. Declare `wire = "w1.0"` in the crate's
`Cargo.toml` before its first record is written, as [Calls and stored values](versions.md#calls-and-stored-values)
explains. The same holds for a settings group defined in a firmware crate: `#[derive(Settings)]` reads the wire
version of the crate it is in.

## The store's own format

The record format and the layout of the store's pages are defined by `ww_settings` itself, not by your settings. A
change to either is a breaking change of `ww_settings`. A firmware that finds a record in an unknown format leaves it
alone instead of overwriting it. The store then reports itself as read-only.

## Where to go next

* [The checker](checker_tool.md) compares two versions of an API and says which bumps a change needs.
* [Snapshots](snapshots.md) explains what a snapshot holds, settings groups included.
* [The settings store](../advanced/settings_store.md) builds the store these rules apply to.
