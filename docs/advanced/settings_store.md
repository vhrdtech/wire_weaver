---
level: advanced
---

# The settings store

[Settings that survive a reboot](../basic/settings.md) keeps two settings in flash and serves them as [[properties]].
This page and the four after it look at `ww_settings`, a small store for a device's settings in its own
NOR flash. This page covers the parts a device puts together. They are groups of settings, the keys that keep them apart, and the two types that hold them in RAM and in flash. The next pages cover
when the store writes, what it writes, how much flash it needs, and what a power cut does to it.

The pages use the settings example again. `settings_api` in [`examples/settings_api/src/lib.rs`] holds the API
and the groups, `settings` in [`examples/settings/src/lib.rs`] the device on a simulated flash, and
[`examples_mcu/nucleo_g0b1re/src/bin/settings.rs`] the firmware of a Nucleo G0B1RE. The tests of `settings` print
every output shown:

```sh
cargo nextest run -p settings
```

## What a store has to solve

Writing a struct's bytes to a fixed place in flash looks like enough, but it fails in three ways. The power can
fail in the middle of a write. The next boot then reads half of the old value and half of the new one. A firmware
update can add or remove a field, and the new firmware then misreads what the old one wrote. And flash wears out: a
page survives about ten thousand erases, and an erase takes milliseconds to seconds.

`ww_settings` answers each of them:

- A write appends a new record to a log in flash, and the newest complete record wins. A cut write leaves the
  record before it in place, as [Power cuts](settings_power_cuts.md) shows.
- A record holds only the fields that differ from their default, each field's bytes on their own. A firmware skips
  the fields it doesn't know and keeps them when it writes again.
- A write waits until a value settles, and happens only when the record changed. Erases are spread evenly over the
  store's pages.

## A settings group in full

A [[settings group]] is a struct whose fields a device keeps together, in one record. The derive
`ww_settings::Settings` makes a struct one, and every field needs a slot and a default. The user group of the
example has two fields:

```rust
--8<-- "examples/settings_api/src/lib.rs:settings"
```

The slot is the field's number in the record, and the default is its value until someone changes it. Three rules
apply to them:

- Slots run from 0 to 255, are unique, and may come in any order. A slot belongs to its field for good. When a
  later firmware removes the field, the slot goes into `#[settings(retired(..))]` on the struct, and the derive
  refuses to give it to another field. [The rules for settings stored on a
  device](../evolution/rules_settings.md) cover groups that change between firmware versions.
- Field types are [[owned]] types with [[ShrinkWrap]] serialization and `PartialEq`. They include numbers, typed
  numbers such as `Fixed`, `bool`, enums and structs with `#[derive_shrink_wrap]`, and [[arrays]]. `ArrayString<N>` and
  `ArrayVec<T, N>` hold text and lists without an allocator. These are the types a [[property]] takes, so a field and
  the property that serves it share one type.
- Defaults are expressions of the field's type: a literal, an enum variant, a [[constant]] or a constructor call.

The derive writes two things. `Default` puts every field at its default. `SettingsGroup` describes the group to
the store. It holds the slot table with the field names and the name and version of the crate that defines the
group. For each field, it holds the code that compares the field with its default, writes it and
reads it.

A record outlives the firmware that wrote it, so the crate that defines a group declares `w1.0` or later in its
`Cargo.toml`, as `settings_api` does:

```toml
--8<-- "examples/settings_api/Cargo.toml:wire"
```

The derive reads this [[wire version]] when the crate compiles. A group of a crate on the design line `w0`, or of
a crate that declares no wire version, is a compile error that names the crate and its wire version. [Calls and
stored values](../evolution/versions.md#calls-and-stored-values) explains why.

The example has a second group, for data that a production line writes once per board:

```rust
--8<-- "examples/settings_api/src/lib.rs:factory"
```

`serial` is text of up to 16 bytes, stored without an allocator. `sensor` is an enum, and `offset` a voltage in
[[steps]] of 1 µV, typed as [Numbers that know their unit](../basic/units.md) explains.

## Keys: one record per group

One store holds the records of several groups, each under a key of its own, a [`ww_settings::Key`]. Two keys are defined:

| Key | For | A factory reset |
|---|---|---|
| `Key::USER` (0) | what users change at run time | puts it back to its defaults |
| `Key::FACTORY` (1) | data written once at production or calibration, through a debug API only | keeps it |

A group of your own takes another number, such as `Key(2)`. A production station writes the factory group once, and
waits until it is in flash before it reports success:

```rust
--8<-- "examples/settings/src/factory.rs:production"
```

`persist` writes the record at once, where a running device usually waits for the value to settle. [When settings
are written](settings_writes.md) explains both.

## Settings and Store

Two types hold a group. [`ww_settings::Settings`]`<G, N>` holds one group `G`: its value in RAM, its stored record
of up to `N` bytes, and whether the value changed since the last write. [`ww_settings::Store`]`<F, B, K>` holds the flash `F` and a
buffer of `B` bytes. It also tracks where in flash the current record of each of up to `K` keys sits.

A device has one store and one `Settings` per group. The [[simulated device]] of the example keeps them next to its fields:

```rust
--8<-- "examples/settings/src/lib.rs:device"
```

The three numbers are yours to choose:

- **`N`** is the largest record of the group. A record holds a header of 2 to 13 bytes. For each field not at its
  default, it holds the field's bytes and a length of one or two nibbles. [What the store writes](settings_records.md) measures the example's
  records: 9 bytes for the user group with both fields set, 29 for the factory group. `Settings` keeps two buffers
  of `N` bytes, the stored record and the next one.
- **`B`** is at least 32 bytes and a multiple of the [[flash word]]. The store reads and writes flash through it a
  chunk at a time, and puts one field's bytes there while it builds a record.
- **`K`** is how many keys the store tracks, 8 by default.

`Store::new` takes the flash and the range of addresses the store may use. It refuses a range that doesn't start and
end on a page boundary, or that holds fewer than 2 pages, with a [`ww_settings::ConfigError`]. It reads nothing yet: the first
load does.

A program that only reads a group, such as a bootloader that needs the node id of the application, takes no store. It
calls [`ww_settings::reader::read`] with a blocking flash driver, the same range and the key. The function gives the
values that a load gives, and `None` when nothing is stored.

## What a load reports

`Settings::load` reads the group's current record from the store. Every field the record doesn't hold is at its
default, so a group never written before loads as all defaults. A load fails only when the flash itself fails, or
when the group's crate is not on `w1.0` or later. It
returns a [`ww_settings::LoadReport`], which the board's firmware logs at boot. The test prints the same report for an empty flash
and after one write:

```text
--8<-- "docs/generated/settings/load.txt"
```

The report says what the record held, and who wrote it:

- `found` says whether a record was stored for the key at all.
- `writer` is the version of the crate that wrote the record, here `settings_api` 0.1.0. `newest` is the highest
  version whose data the record holds. After a downgrade it is above the running firmware's version.
- `stats` counts the fields read, and the slots the running firmware could not use. `unknown` counts slots of a
  newer firmware, kept on the next write. `bad_fields` counts fields whose bytes didn't decode, such as a new enum
  variant, left at their default and kept. `retired` counts slots of removed fields, dropped on the next write.
- `unreadable` is set when the record is in a format this `ww_settings` doesn't know, or doesn't decode at all.

An unreadable record is not overwritten. Every field is at its default, `Settings::is_read_only()` is true, and a
write fails with `Error::ReadOnly` until a factory reset. A firmware downgraded below the store's format thus leaves
the newer firmware's record intact.

## Where to go next

- [When settings are written](settings_writes.md): the [[debounce]], writing before a reply, and a factory reset.
- [What the store writes](settings_records.md): the bytes of a record, how many fit a page, and how the store moves
  through its pages.
