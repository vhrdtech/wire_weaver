---
level: advanced
---

# JSON and TOML for any API

A program that reads a device it doesn't know needs the values in a form other tools take. [The previous page](dynamic_client.md) built such a program. `ww_json` turns the values of any API into JSON and back, and describes both with a JSON Schema. The same walk reads and writes [TOML](#toml), for settings files.

It works from the API model, which comes from [[introspection]] data or an [[API crate]], so nothing is written per command. An MCP [[server]], a web [[client]] or a script gets arguments as a JSON object and results as JSON. It also gets a schema per [[method]], [[property]] and [[stream]] item.

The example program reads channel 1's rating of the bench supply, a `Limits` struct, and writes it in each form:

```rust
--8<-- "examples/bench_supply/examples/json.rs:forms"
```

The JSON codec is a `Codec` over the model. It converts `ValueOwned`, the [[dynamic client]]'s value, to `serde_json::Value` and back. Serializing to bytes is the dynamic client's job. A rating comes out like this:

```console
--8<-- "docs/generated/bench_supply/json.txt"
```

The numbers carry their units, as text. Writing a value back goes through the same codec, and accepts the text in any unit that converts exactly:

```rust
--8<-- "examples/bench_supply/examples/json.rs:back"
```

The JSON Schema of a type is a complete document, which a tool can use to validate input before it sends anything:

```rust
--8<-- "examples/bench_supply/examples/json.rs:schema"
```

## The model in a program

A host program that talks to a device has the device's [[introspection]] data. A program may only read and write values of its own types, such as settings files or an MCP [[server]] of its commands. It takes the model from the [[API crate]]: `bundle` in a `ww_codegen!` call there emits the whole model as a byte const (API-73).

```rust
// in the API crate, next to the root: emits `SETTINGS_BUNDLE`
ww_codegen!(crate :: Settings, bundle = "no_docs"); // or "with_docs"
```

```rust
use shrink_wrap::DeserializeShrinkWrapOwned;
let mut bundle = ww_self::ApiBundleOwned::from_ww_bytes_owned(&settings_api::SETTINGS_BUNDLE)?;
ww_self::generics::prepare(&mut bundle)?;
let codec = ww_json::Codec::new(&bundle).root("settings");
```

Unlike a device's `WW_SELF_BYTES`, nothing is left out. Dependency types, such as `ww_si`'s quantities or a [[standard library]] trait, are in the bytes, so no [[snapshot]] is looked up. The API crate stays free of the runtime: the call needs no server, [[client]] or `for <struct>`. With `"with_docs"` the bytes are those of the bundle `wire_weaver_core::load` gives from source, so tests and the installed program use the same model.

## The forms

| WireWeaver | JSON |
|---|---|
| `bool` | `true`, `false` |
| integers, `UNib32`, `u4`, nibbles | number; beyond ±2⁵³ a decimal string |
| `f32`, `f64` | number; `"NaN"`, `"inf"`, `"-inf"` as strings |
| `String` | string |
| `char` | string of one character; another length is refused |
| `EnumSet<E>` | list of variant names, `"<unknown N>"` for a newer variant |
| `Vec<u8>`, `[u8; N]` | lowercase hex string; a list of numbers is accepted |
| `Vec<T>`, `[T; N]`, `Series<T>`, tuple | list |
| struct with named fields | object, in the order of the definition |
| tuple struct | list; with one field its value |
| unit struct | `null` |
| enum unit variant | `"Variant"` |
| enum variant with fields | `{"Variant": fields}` |
| enum variant of a newer version | `"<unknown N>"` |
| `Option<T>` | `null` or `T` |
| `Result<T, E>` | `{"Ok": T}` or `{"Err": E}` |
| `Range`, `RangeInclusive` | `[start, end]` |
| `Quantity`, `AnyQuantity`, `Fixed`, `Point`, `Coded` | text with its unit, `"5 ms"` |
| `Index`, `IndexFrom1`, `Seq` | the number; text with its unit where `Of` names one, `"3 sample"` |

Output is deterministic: the same value is the same text. Input is strict: an unknown field, a value of another kind and a number that does not fit are errors.

### Big numbers

A JSON number is a double in most parsers, exact up to 2⁵³. An integer beyond it is written as a decimal string, and read back from a string or a number:

```json
"18446744073709551615"
```

The same goes for `i128`, `u128` and a `Fixed` of `u64` (a timestamp in µs). Floats are numbers, written by their shortest text, so an `f32` `0.1` is `0.1`. NaN and the infinities are strings.

### Quantities

A quantity is written as text in the field's own unit and scale, exactly: `"5 ms"` for a `Fixed<Second, Milli, u16>`, `"4 KiB"`, `"3300 mV"`. A scale without a symbol is its factor, `"2048·33/40960 V"`. A `Point` is shown in its [[origin]], `"25 °C"`, `"90.25 °"`.

Input takes the same text, or the text in any prefix or unit of the same quantity that converts exactly. A time reads in seconds, minutes, hours, or days: `"1 d"` into `Hours<u16>` is 24 h, and `"2 min"` into `Secs<u16>` is 120 s. The quantity is the unit's kind, not only its dimension, so a becquerel is never read as a hertz and a radian never as a ratio:

```json
"0.005 s"     → "5 ms"
"5000 µs"     → "5 ms"
"1 min"       → "60000 ms"
"298.15 K"    → "25 °C"   (board_temp, raw / 256 + 25 °C)
"1.5 µs"      → error: 1.5 µs can't be written into Fixed<Second, Milli, u16, Unbounded>: not a whole number of ms
"5 V"         → error: `5 V`: expected a quantity in Second (s), e.g. `1 s` or with a prefix
"6 s"         → error: 6 s can't be written into Fixed<Second, Milli, u16, Range<1, 5000>>: 6000 is out of 1..=5000
"90 s"        → error: 90 s can't be written into Fixed<Minute, One, u16, Unbounded>: not a whole number of min
```

A plain number is the stored number of a `Fixed`, `Index` or `Seq`, as Python accepts it: `5` into `Fixed<Second, Milli, u16>` is 5 ms. For a `ww_si::Quantity<U>`, it is the number in the unit itself. A `Point` takes no plain number, since it could be the raw or the shown one. An `AnyQuantity` has no unit to read one in. A ratio in tenths or thousands has no symbol for its scale, so it is written with an exponent: 35 in `Fixed<Ratio, Deci, u16>` is `"35e-1"`. Such a text is the ratio itself, 3.5.

An `Index`, `IndexFrom1` or `Seq` counts an `Of` (STD-61's counting units: `Sample`, `Frame`, `Packet`, ...); where `Of` names a unit, the codec writes it the same way, text with that symbol (`"3 sample"`), not only the number. A marker with no `unit!` of its own (hand-written, or from a bundle older than INT-13) has no symbol to write and stays a plain number either way. Input still takes the plain number for either kind, except under [strict units](#units-required).

### Units required

In a file a person writes, such as a settings level, a plain number is a trap: `handshake = 5` reads as 5 s today and as 5 ms once the field's scale changes. A codec made with `Codec::new(bundle).strict_units()` refuses a plain number, or a string holding only a number, for every quantity whose unit has a symbol. The error names the unit expected:

```text
settings.session.handshake: `5` is a number without its unit: write it with one, e.g. `5 s`
```

The rest works as in the default codec:

- A ratio has no symbol, so its plain number is the ratio itself: `0.5` is 50 %.
- Text with a unit and clock text read as before.
- The output is unchanged, so the codec reads back what it writes.
- Its schemas say that a plain number is not accepted.
- A count (`Index`, `IndexFrom1`, `Seq`) whose `Of` names a unit is the same trap, and the same refusal: the default
  codec already writes it with the unit (`"3 sample"`), so strict only closes the input side. A count with no
  named `Of` has no symbol to require and stays a plain number under strict too.

A `ww_si::Quantity<U>` stores any number type, and the codec reads text as an `i32` or `f32`. A value read back is the same quantity, possibly with another number type than the device sent.

### Clock text

A quantity of seconds also reads clock text, in three forms:

- `H:MM:SS`: `"3:31:15"` is 12675 s.
- `H:MM:SS.fff`, with any number of decimals: `"3:31:15.250"` is 12675.25 s.
- `MM:SS`: `"31:15"` is 1875 s.

Minutes and seconds are 00 to 59, hours are not limited, and a leading `-` is a negative time. The text becomes exact decimal seconds and converts into the stored scale like any other input, so a fraction the scale cannot hold is an error, never rounded: `"0:00:01.0005"` into a `Fixed<Second, Milli, u16>` is refused. Other units do not read clock text. The schema's description of a quantity of seconds lists the forms.

`ww_json::clock_text(&value, ty, bundle)` writes the same text on request, for a consumer that shows it beside the exact value: `Some("3:31:15.25")` for 12675.25 s, `None` for a value that is not a whole number of nanoseconds, or not a time. The default codec's output stays the exact text in the stored unit (`"12675250000 µs"`).

`Codec::new(bundle).clock()` writes every quantity of seconds that has clock text as clock text, for a reader who thinks in times, a person or a language model: `"3:31:15.25"`. Clock text down to the nanosecond is exact, so what it writes reads back into the same value with any codec. A time with no clock text (a float, a fraction below a nanosecond) and every other quantity is written as before, in the largest exact prefix if `.scaled()` is set too. The schemas of such a codec say so in the description and mark the quantity `"x-clock": true`.

### Scaled output

A field in nanoseconds writes a 12-second interval as `"12345000000 ns"`, which a person or an AI agent has to count digits to read. A codec made with `Codec::new(bundle).scaled()` writes a quantity in the largest prefix of its unit that keeps it exact, with a number of at least 1: `"12.345 s"`. Input is unchanged, so the codec reads what it writes back into the same stored number.

```json
12345000000 ns   → "12.345 s"    (Nanos<i64>)
1500 µs          → "1.5 ms"      (Fixed<Second, Micro, u64>)
999 µs           → "999 µs"
7200000000 µs    → "7200 s"      (never kiloseconds)
-2500 µW         → "-2.5 mW"
12345 c°         → "123.45 °"
4096 KiB         → "4096 KiB"    (a binary prefix stays)
3300 mV          → "3300 mV"     (a Quantity<Volt> keeps the prefix the device chose)
```

The prefix is a multiple of three (milli, micro, and so on) or the type's own, and never above the unit itself or the type's own prefix. A value in seconds is therefore never written in kiloseconds, and a value in bytes never in kilobytes. Only a `Fixed` or `Coded` value with an integer storage at a power of ten scales, because its type fixes the scale that the text converts back into. A float, a binary prefix, a scale like `33/40960 V`, a `Point`, a `ww_si::Quantity<U>`, and an `AnyQuantity` are written as the default codec writes them. The scaled form applies to TOML too, since both forms share one writer.

Each scaled text is checked by reading it back into the stored number. A text that does not read back exactly is not written: a value with 19 significant digits stays in its stored prefix, and a ratio in the unit itself, which has no symbol, stays in percent.

### Arguments

A [[method]]'s or [[stream]] function's arguments are one object by name, in the order of the definition. A `#[flatten]` argument's fields stand in its place. An argument with a default (`#[default]`, a trailing `Option`, `Vec` or `String`) may be left out:

```json
{"delay": "2 s"}     → {"delay": "2000000 µs"}   (wait)
```

## Errors

An error names the JSON path of the failing value and what was expected:

```text
args.delay: 6 s can't be written into Fixed<Second, Micro, u32, Range<0, 5000000>>: 6000000 is out of 0..=5000000
value.small: 99 is out of range for ub4
value: 256 is out of range for u8
```

`ww_json::JsonError` has the `JsonPath` (`args.timeout`, `items[2].name`) and an `ErrorKind`: `WrongType`, `OutOfRange`, `UnknownField`, `MissingField`, `UnknownVariant`, `Length`, `Quantity`, `Unsupported`, `Model`, `Mismatch`, `TooDeep`.

## Structural form

`Codec::raw()` writes quantities as the structs they are on the wire (`{"value": 5000}`, `{"prefix": "Milli", "value": {"U32": 3300}}`) and byte lists as lists. It is what the [[conformance corpus]] is written in, so every consumer reads the same values ([conformance](../serdes/conformance.md)).

## TOML

`ww_json::toml` is the same codec for TOML files, such as an application's settings levels, on `toml_edit` (re-exported as `ww_json::toml_edit`, without serde). It follows the JSON form's rules, with what TOML holds natively:

| WireWeaver | TOML |
|---|---|
| integers | integer; beyond `i64` a decimal string, so a `u64` tick count stays an integer up to 2⁶³ |
| `f32`, `f64` | float, `nan` and `inf` included |
| struct with named fields | table; a nested struct is a sub-table `[audio.limits]` |
| unit struct | empty table `{}` |
| enum unit variant | snake_case string, `"fast_start"`; the name as defined is read too |
| enum variant with fields | `{fast_start = fields}` |
| `Option<T>` | the key left out for `None`; a `None` inside a list has no form |
| quantities | text with the unit, `"300 ms"`, `"16 kHz"`, read in any unit that converts exactly |
| lists, tuples, `Result`, bytes, ranges | as in JSON |

A date or time of TOML has no value in the model and is refused.

```rust
use ww_json::toml_edit::DocumentMut;
let codec = ww_json::Codec::new(&bundle).root("streamer");
let base = codec.from_toml(&built_in_doc.as_item(), ty)?;   // the type's Default, encoded once
let level: DocumentMut = text.parse()?;
let settings = codec.decode_onto(&base, &level, ty)?;       // each level onto the one before
```

A program that reads settings levels a person edits makes its codec with [`.strict_units()`](#units-required), so that every quantity carries its unit: `handshake = "5 s"`, `invite_lifetime = "1 d"`.

`decode_onto(base, table, ty)` sets only the keys the table holds and keeps every other field of `base`. A key naming a nested struct, or a `Some` option of one, goes onto that field key by key; any other key replaces the field. A caller's built-in level is the type's `Default` encoded to a value. Each level's table goes onto the result of the one before, so field defaults need not enter the API model. `to_toml` gives the full table.

`write_onto(&mut level, &base, &settings, ty)` is the inverse, for write-back: it edits the parsed document so that `decode_onto` of it gives `settings`.

- A key whose value already decodes to the wanted one stays as typed: `"0.4 s"` stays, although the encoder writes `"400 ms"`.
- A changed key gets its new value with the old one's comment.
- A field equal to `base` that the level doesn't name is not added.
- Untouched lines and comments stay:

```toml
# the streamer's level
[audio]
gain = 3.0 # louder        ← was 2.0
window = "0.4 s"   # as typed

[audio.limits]             ← added: strict differs from the base
strict = true
```

### Markers

`decode_onto` reads two markers, a one-key inline table in place of a field's ordinary value:

| Marker | Means |
|---|---|
| `{ unset_to_none = true }` | an `Option` field is `None` over any base value, where a left-out key would keep it |
| `{ use_parent = true }` | the field keeps the base's value outright, the same as leaving the key out |

```toml
[audio.limits]
max_clip_length = { unset_to_none = true }   # the channel clears the streamer's limit
window = { use_parent = true }               # explicit: this level keeps the channel's value
```

`write_onto` writes `{ unset_to_none = true }` when it must: for `None` set over a base that has a value. TOML's own way of saying so, leaving the key out, would read back as the base's value instead. `write_onto` never writes `{ use_parent = true }` itself, since it leaves out a field equal to the base. It keeps an existing line of either marker as long as the value it stands for still matches, like any other untouched key.

No struct field may be named `unset_to_none` or `use_parent`. A one-key table of either name is always read as the marker, never as a struct's own value, so the two names stay unambiguous.

Errors are the JSON form's, with the path from the root:

- An unknown key is `UnknownField`, with the names valid there, so a caller can offer the nearest.
- A value of another kind is `WrongType`.
- A value that doesn't parse in its unit is `Quantity`.

```text
streamer.audio: no field `span`, expected one of: window, rate, duty, gain, mode, limits
streamer.audio.window: `3 V`: expected a quantity in Second (s), e.g. `1 s` or with a prefix
```

## JSON Schema

`ww_json::schema` writes a JSON Schema (draft 2020-12) of the same forms:

- `item_schemas(item, bundle)` for one API item: the arguments of a [[method]] as an object, its result, the value of a [[property]], the item of a [[stream]];
- `type_schema` and `args_schema` for any type or argument list.

Each schema is a complete document with the `$defs` it refers to, and doc comments become its `description` fields. A test validates every value the codec writes for the [[conformance corpus]] against the schema of its type.

These functions describe the default codec. The methods of the same names on `Codec` (`codec.item_schemas(item)`, `codec.type_schema(ty)`, and `codec.args_schema(args)`) describe the form that codec writes, so a scaled codec's schemas say that its quantities are scaled. A quantity that the scaled codec writes in another prefix carries `"x-scaled": true` and an example in its description, such as `` `1.5 s` for `1500000 µs` ``. The structural form has no schema.

A struct is an object with `properties` in the order of the definition and `additionalProperties: false`. Its `required` lists the fields without a default that are not `Option`. An enum is a `oneOf`: `{"const": "Unit"}` or `{"Variant": fields}`. A quantity is a string that names its unit and [[bounds]]:

```json
{
  "type": "string",
  "x-min": "1 ms",
  "x-max": "5000 ms",
  "description": "A quantity of Second, written as text with its unit: `5 ms`, in whole ms (stored as u16), from 1 ms to 5000 ms. Any unit and prefix that converts exactly is accepted too. A plain number is taken as ms.",
  "x-quantity": "fixed",
  "x-unit": "ms",
  "x-storage": "u16"
}
```

An integer that a JSON number does not hold exactly is a number up to ±2⁵³ or a decimal string. Its range is in `description` and `x-range`:

```json
{"anyOf": [{"type": "integer", "minimum": 0, "maximum": 9007199254740992}, {"type": "string", "pattern": "^-?[0-9]+$"}],
 "description": "An integer from 0 to 18446744073709551615: a number up to ±2^53, a decimal string beyond.",
 "x-range": ["0", "18446744073709551615"]}
```

- Bytes are a hex string or a list of numbers.
- A string has a `maxLength` for `MaxLen`.
- A fixed-size list has `minItems` and `maxItems`, and a tuple is `prefixItems`; the unit `()` is an empty list, `maxItems: 0`.
- A recursive type is one `$defs` entry referring to itself.

The schema is never looser than the codec: it names the forms the codec writes. It leaves out two forms the codec also takes, a whole float for an integer and a plain number for a quantity.

## Where to go next

[Streams in depth](streams.md), the next page, starts the chapter on [[streams]] and [[observing]].
