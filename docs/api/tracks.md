---
level: advanced
---

# Tracks: how a stream is recorded

A [[recorder]] that writes a device's [[streams]] to a tape (`ww_tape`, through `ww_tape_bundle` in the ww_tools repository) needs to know what an item of each stream is on the tape: an [[event]] at an instant, an event with a start and an end, or a The layout of a stream is one of three:

| Layout   | An item on the tape                                                                                  |
|----------|------------------------------------------------------------------------------------------------------|
| `points` | an event at an instant, the item its payload; what a stream without `#[track]` is                     |
| `spans`  | an event with a start and an end, which the tape holds; the item holds the rest                       |
| `series` | a sample at an exact period, no time per item; the writer gives the period, the API doesn't           |

- The layout comes first, then `dims(..)` and `flags` in any order, each at most once.
- `dims(input, producer, ..)` names the dimensions a track of the stream may carry, at most 16, each once. A writer
  gives their values when it records (`input=mic1`); a name not listed is refused. Without `dims` a track has none.
- `flags`: every item carries a `u32` flags word beside it (a severity in its low bits, which summaries OR together).
  Points and spans only; `#[track(series, flags)]` is refused.
- A `series` item is a number, a fixed-size [[array]] of numbers or a struct of numbers, nested (each number a channel,
  a `Fixed<..>` is its number). Anything else (a bool, a string, a vector, an enum, an option) is refused when the
  API is loaded. A dependency's type the device leaves out of its [[introspection]] data is checked by the recorder once
  the host has put its definition back (`ApiBundleOwned::series_shape` answers `Unresolved` until then).
- Only streams a device sends are recorded: `#[track]` on a [[method]], [[property]], const, [[sink]] or `ww_impl!` is refused.
  A trait's `#[track]` reaches the streams of that trait, not those of the traits it has through `ww_impl!`, which
  have their own.

The model names no tape type: a recorder maps `points` to `ww_tape`'s `EventsDef { ends: Instants }`, `spans` to
`EventsDef { ends: Spans }` and `series` to a `SeriesDef`. Changing a stream's layout or `flags`, or dropping a name
from `dims`, makes its tracks other tracks: `ww api check` reports a break of the [[API crate]] that keeps the wire,
adding a name is compatible ([recorded streams](../evolution/rules_api.md#attributes-that-only-describe)).

