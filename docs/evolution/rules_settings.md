---
level: advanced
---

# Rules for stored settings

A [settings store](../api/settings.md) keeps a record per group of settings in the device's flash. That record
outlives the firmware that wrote it: an update reads the old firmware's record, and a downgrade reads the new one's.
So a settings group has to evolve as carefully as an API, with one difference that makes its rules looser.

## Why settings evolve more freely

Each field of a settings group has a **slot**, a number that stays with it in every firmware. The settings example's
group gives its two fields slots 0 and 1:

```rust
--8<-- "examples/settings_api/src/lib.rs:settings"
```

The store writes each field as a byte blob of its own, tagged with its slot. Any firmware can therefore step over a
slot it doesn't know, wherever that slot sits. A [sparse struct](rules_types.md#sparse-structs-and-series) on the
wire can't do that, since a reader there has to know every slot before the last one.

## Adding and removing fields

**A new field** takes any slot that was never used, also one in a gap between older slots. An older record reads it
as its default. An older firmware keeps the field unchanged when it writes its own record.

**A field that goes away** keeps its slot reserved: list the slot in `#[settings(retired(..))]`, and the derive
refuses to give it to another field. A record that still holds the field is read without it, and the slot is dropped
on the next write. A downgrade to a firmware that still has the field then finds it at its default.

**Renaming a field** is fine, since the slot is what is stored. Moving a field to another group is a new field there
and a retired one here; copying the value over is the firmware's job when it loads the store.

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

## The store's own format

The record format and the layout of the store's pages are defined by `ww_settings` itself, not by your settings. A
change to either is a breaking change of `ww_settings`. A firmware that finds a record in a format it doesn't know
leaves it alone instead of overwriting it, and the store reports itself as read-only.

## Where to go next

* [The checker](checker_tool.md) compares two versions of an API and says which bumps a change needs.
* [Settings that survive a reboot](../api/settings.md) builds the store these rules apply to.
