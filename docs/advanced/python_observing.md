---
level: advanced
---

# Python: observing every sample

[Watching a value](../basic/observing.md) [[observes]] one [[property]]. A property that the device measures often, such
as the analyzer's supply voltage, changes between two updates. If you need each measurement, not only the latest, the
property is declared `+batched`, and you can observe every sample of it. This chapter observes a whole [[trait level]]
from Python, with the `vio` property of `examples/capture`. It shows the API's side in [Observing
properties](every_sample.md).

Start the simulated analyzer in a terminal of its own, and run each script from `examples/capture_py`:

```sh
cargo run -p capture --example capture_sim
```

## What can be observed

A [[trait level]] is [[observed]] as a group. `observable_properties()` lists the [[properties]] of a level that accept
it, with their types. [`examples/capture_py/observe_vio.py`] asks for every sample of `vio`, in updates at most 5 ms
old:

```python
--8<-- "examples/capture_py/observe_vio.py:observe"
```

```text
--8<-- "docs/generated/capture/observe_vio_py.txt"
```

The configuration maps a property name to a mode. `None` means every change, a number is a period in milliseconds,
and a `dict` with `"samples"` asks for every sample. Its value is the longest the device may hold a sample before it
sends. A second entry, `"every"`, takes only the first sample in each period, which thins the samples on the device.

An update is a `dict`. `values` holds the newest value of each property. `samples` holds the samples taken since the
last update, oldest first, each as the device time and the value. Here the times are the device's
microsecond clock, so the script prints them relative to the first sample. The three measurements of the burst come
in one update.

## Reading the samples as columns

For a fast [[property]], a list of tuples is slow to handle. `recv_batch()` returns the samples of each property as
numpy columns instead:

```python
--8<-- "examples/capture_py/observe_vio.py:columns"
```

The `batches` entry of a property has a `t` column of times in seconds and a column for its values. The column of a
number is named `value`, and a struct has a column per field. The device sends the [[batch]] of one update whole, so the
columns have the same length.

## What the device may refuse

The device decides how much it sends. `obs.budget` is the number of bytes per second it applies to the whole level.
`obs.refused` lists what it did not apply, for example a mode that a firmware without sampling does not offer. Check
both after you start [[observing]], as the device answers rather than failing the call.

Dropping the last [[observer]] of a level, or leaving its `with` block, unsubscribes it on the device.

## Where to go next

- [Observing properties](observe_levels.md) explains budgets, tiers and the cost of every sample.
- [Python: streams that lose nothing](python_streams.md) reads the logic samples that the analyzer takes beside the
  supply voltage.
- [Python: working without a device](python_offline.md) reads an API from its source and rescales stored numbers.
