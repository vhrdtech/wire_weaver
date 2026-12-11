---
level: advanced
---

# Tracks: how a stream is recorded

A [[recorder]] writes a device's [[streams]] to a tape: `ww_tape`, through `ww_tape_bundle` in the ww_tools repository. It needs to know what an item of each stream is on the tape. An item may be an [[event]] at an instant, an event with a start and an end, a sample of a series, or a state that holds until the next one. The `#[track(..)]` attribute on a stream, or on its trait, names this layout.

What the tape holds for one stream is a [[track]]. The layout of a stream is one of four:

| Layout   | An item on the tape                                                                                  |
|----------|------------------------------------------------------------------------------------------------------|
| `points` | an event at an instant, the item its payload; what a stream without `#[track]` is                     |
| `spans`  | an event with a start and an end, which the tape holds; the item holds the rest                       |
| `series` | a sample at an exact period, no time per item; the writer gives the period, the API doesn't           |
| `state`  | the stream's state from its instant until the next item; a reader asks for the state at a place       |

- The layout comes first, then `dims(..)` and `flags` in any order, each at most once.
- `dims(input, producer, ..)` names the dimensions a track of the stream may carry, at most 16, each once. A writer
  gives their values when it records (`input=mic1`), and the recorder refuses a name not listed. Without `dims`, a
  track has none.
- `flags`: every item carries a `u32` flags word beside it, with a severity in its low bits that summaries OR
  together. Only points and spans take it; the macro refuses `#[track(series, flags)]` and `#[track(state, flags)]`.
- A `series` item is a number, a fixed-size [[array]] of numbers or a struct of numbers, nested. Each number is a
  channel, a `Fixed<..>` counts as its number, and a bool is a number of one bit. The macro refuses anything else: a
  string, a vector, an enum, an option.
- A `state` item is any type. An item equal to the state in force changes nothing, so a writer writes only changes.
  A set of things present, such as the faces on screen, is one state item: each change of the set is one item, and
  how long one member stays is the stretch from the item that adds it to the one that drops it.
- The device may leave a dependency's type out of its [[introspection]] data. The recorder checks such a type once the
  host has put its definition back; until then, `ApiBundleOwned::series_shape` answers `Unresolved`.
- A recorder records only the streams a device sends. The macro refuses `#[track]` on a [[method]], [[property]],
  const, [[sink]] or `ww_impl!`. A trait's `#[track]` reaches the streams of that trait, not those of the traits it
  has through `ww_impl!`, which have their own.

The model names no tape type. A recorder maps `points` to `ww_tape`'s `EventsDef { ends: Instants }`, `spans` to
`EventsDef { ends: Spans }`, `series` to a `SeriesDef`, and `state` to `EventsDef { ends: Instants }` with
`TrackRepeat::State` in the track's definition. Changing a stream's layout or `flags`, or dropping a name
from `dims`, turns its tracks into other tracks. `ww api check` reports that as a break of the [[API crate]] that keeps
the wire. Adding a name is compatible ([recorded streams](../evolution/rules_api.md#attributes-that-only-describe)).

## Where to go next

[Introspection](introspection.md), the next page, shows how a device describes its whole API to a host.

