# Changelog

## Unreleased

### Fixes

- A ratio written with an exponent, `35e-1` for 35 tenths, reads back as itself, not as the stored number (INT-14).
- A number too large for its `f32` or `f64` is refused as out of range, not read as infinity or NaN (INT-14).
- A quantity's whole number is written in the narrowest type that holds it, not `i32` (INT-30).

### Features

- `Codec::strict_units` refuses a quantity written as a plain number, naming the unit expected; its schemas say so (INT-28).
- A quantity reads in any unit of its quantity that converts exactly: `"1 d"` into `Hours<u16>`; `"90 s"` into minutes is refused (INT-29).
- An `EnumSet<E>` is a list of variant names, `<unknown N>` for a newer variant's bit (INT-27).
- A `char` is a string of one character; another length is `ErrorKind::Length` (INT-26).
- A quantity of seconds reads clock text, `H:MM:SS`, `H:MM:SS.fff` and `MM:SS`, exactly into its scale; `clock_text` and `clock_text_of` write it; the schema lists the forms (INT-25).
- `RawUnsized` values are hex strings; an enum without variants has a schema nothing matches (SRV-98).
- `Codec::scaled` writes a quantity in its largest exact prefix (`"12.345 s"`); `Codec::type_schema`, `args_schema`, `item_schemas` describe it (INT-19).
- `schema::item_schemas` answers no schema for a mount slot, a level like a trait (SRV-76).
- Depends on `ww_quantity`, not `wire_weaver_client`: no client runtime, codegen or snapshot fetch (`ureq`, `rustls`) in its tree.
- `ww_json::toml`: values to and from `toml_edit` by the JSON form's rules, `decode_onto` for settings levels, `write_onto` keeping comments (INT-18).
- `ww_json::toml`'s `decode_onto` reads `{ unset_to_none = true }` (an `Option` field is `None` over any base value) and `{ use_parent = true }` (keeps the base's value, same as leaving the key out); `write_onto` writes the first where a left-out key would read back wrong and leaves either alone when unchanged (INT-18).
- New crate: `ww_json::Codec` (`to_json`, `from_json`, `args_to_json`, `args_from_json`, `raw`) turns the values of any API type into JSON and back, guided by the API model; quantities are text with their unit (`"5 ms"`), integers beyond ±2⁵³ strings, `Vec<u8>` hex. `JsonError` names the JSON path and what was expected (INT-14).
- `schema::item_schemas`, `type_schema` and `args_schema`: a JSON Schema (draft 2020-12) of the arguments, result, value and stream item of every API item, with doc comments, bounds, `x-unit`, `x-min` and `x-max` for quantities and `$defs` for recursive types (INT-15).

### Fixes

- The unit `()`'s schema is an empty list without `prefixItems`, which draft 2020-12 requires non-empty; `Result<(), E>` validates (INT-15).
- A quantity past `i64` written as text reads back: `"18446744073709551615 µs"` into a `Fixed` of `u64`.
- A count (`Index`, `IndexFrom1`, `Seq`) whose `Of` names a unit writes with its symbol (`"3 sample"`), not a plain
  number: a settings file the codec writes now reads back under `Codec::strict_units`, the same as any other
  quantity. A count with no named `Of` stays plain; the non-strict reader still reads a named count's old plain
  form; the schema is text with the unit for a named count, an integer otherwise (P2401#14dec-2328, INT-28).
