---
level: advanced
---

# `ww observe` and `ww stream`

Both commands print what a device sends until you press Ctrl+C. `observe` watches [[properties]] that the device
announces as observable, and `stream` reads one [[stream]].

## `ww observe` { #ww-observe }

`ww observe` [[observes]] the `+observe` [[properties]] of one [[trait level]] ([Observing
properties](../../advanced/observe_levels.md)) from [[introspection]] alone. It uses the same [[dynamic client]] that
[Python](../../advanced/python_observing.md) uses. You write the path of the level with dots and indices, such as
`motor` or `bank[0]`, and leave it empty for the root of the API.

```ww
$ ww observe motor --rate 10
observing motor (3 properties): speed, current, position
budget: 20.0 kB/s
Ctrl+C to stop
{speed: 1500, current: 3, position: 1024}  rate 98.2/s  link 982/s
```

Without `--rate`, the device reports every observable property when it changes. With it, the device sends all of them
periodically, at that rate in milliseconds. Each update prints the present values, the measured rate of updates and the bytes per second that
they cost on the link.

`--samples MS` observes every sample of the `+batched` properties of the level, in [[batches]] at most `MS` old
([Every sample](../../advanced/every_sample.md)). Each sample prints on a line of its own with its device time in
seconds, and the other properties print as before.

```ww
$ ww observe foc --samples 5
  4294.966696 i_a: 1250 mA
  4294.966736 i_a: 1262 mA
  ..
```

```text title="ww observe --help"
--8<-- "docs/generated/cli/observe.txt"
```

## `ww stream` { #ww-stream }

`ww stream` prints the items of one [stream](../../api/streams.md), from [[introspection]] alone. It reads plain,
counted and [[reliable streams]], and prints one item per line. With `--batches`, it prints whole [[batches]] of a
[batched stream](../../advanced/batched_streams.md). It cannot read a [[stream]] function with arguments yet.

```sh
ww stream samples
ww stream 'bank[0].samples' --batches
```

```text title="ww stream --help"
--8<-- "docs/generated/cli/stream.txt"
```
