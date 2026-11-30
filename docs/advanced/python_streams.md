---
level: advanced
---

# Python: streams that lose nothing

[Python in full](../basic/python_in_full.md) reads a plain [[stream]]: values arrive, and a value the link drops is
gone. Recorded data must arrive complete and in order. This chapter reads, from Python, the two kinds of stream that
promise that. A [[counted stream]] says exactly what it missed. A [[reliable stream]] makes the device keep what it
sent until you confirm it.

The device is the logic analyzer of `examples/capture`, which [Streams that lose nothing](lossless.md) shows from
Rust. Start the simulated analyzer in a terminal of its own, and run each script from `examples/capture_py` with
`uv run python SCRIPT.py`:

```sh
cargo run -p capture --example capture_sim
```

## Opening a reliable stream

The analyzer records into a [[reliable stream]], `samples`. Its [[stream]] function takes a configuration and answers
with what the device does. [`examples/capture_py/record.py`] opens it, records a burst of 300 samples and reads the
blocks:

```python
--8<-- "examples/capture_py/record.py:record"
```

`open()` passes its arguments to the stream function and returns its answer. A refusal, such as a rate above the
analyzer's clock, raises `RemoteError`. Here the device recorded at 8 MHz, the nearest rate below the 10 MHz asked
for. `recv_event()` returns a `dict` whose `kind` says what happened. For an item it has the position of the first
sample (`pos`), the number of samples (`units`), the device time in seconds (`t`) and the `value`.

With `ack="explicit"`, a block counts as received only when you call `ack()`. Call it once the data is safe, for
example after writing it to a file. If the program crashes in between, the device still has the block. Without it,
a block is confirmed as soon as `recv()` hands it to you.

```text
--8<-- "docs/generated/capture/record_py.txt"
```

## Saving where you are

`cursor` is a pair of the session and the position up to which everything is confirmed. Save it next to your data.
`stats` counts what the [[stream]] did:

```python
--8<-- "examples/capture_py/record.py:stats"
```

A session is one opening of the stream on the device. It changes when the device opens the stream again or loses its
store, which makes an old [[cursor]] useless.

## Resuming from a cursor

A host may stop listening to a [[stream]], because the program restarted or the link dropped. The device keeps the
unconfirmed blocks in its store, and `open(cursor=...)` fetches them. [`examples/capture_py/resume.py`] closes the
stream after the first block:

```python
--8<-- "examples/capture_py/resume.py:close"
```

The device goes on sampling while nobody listens. Opening again with the saved [[cursor]] delivers everything after it:

```python
--8<-- "examples/capture_py/resume.py:resume"
```

```text
--8<-- "docs/generated/capture/resume_py.txt"
```

A resume gives no arguments and returns no answer, because the device continues the session it has. It sends two
runs side by side: the newest blocks at once, with `run` set to `"live"`, and the older ones, with `run` set to
`"backfill"`. Each run is in order. When the [[backfill]] is complete, a `backfill_done` [[event]] says so.

## Counted streams: knowing what was missed

The `edges` [[stream]] has no store. The device numbers every edge and keeps nothing, so a host that is too slow, or an
edge buffer that overflows, loses edges. What differs from a plain stream is that the loss is reported.
[`examples/capture_py/edges.py`] records 100 samples of an input that changes at every sample. The [[simulated device]]
holds eight edges per burst:

```python
--8<-- "examples/capture_py/edges.py:edges"
```

```text
--8<-- "docs/generated/capture/edges_py.txt"
```

A `gap` [[event]] marks a [[gap]]. It says where the loss is (`at`, in positions), how many units are missing (`units`),
and why (`cause`). The cause is one of `device`, `link`, `store` or `host`, and tells which side to fix. A position
counts units, not events. The edge after the gap has position 99, because the 91 edges the device dropped still took
numbers.

`recv()` and iterating over the stream return only values. They skip gaps, which `stats` counts by cause.

## What each kind promises

| | Plain stream | Counted stream | Reliable stream |
|---|---|---|---|
| Items carry positions | no | yes | yes |
| Losses are reported | no | yes, as a gap | yes, as a gap, only when the store was full |
| The device resends | no | no | yes, from its store |
| Resume from a cursor | no | yes, with the losses reported | yes, with the backlog |

## Where to go next

- [The device side](lossless_device.md) shows the device side of this example.
- [Where stream data gets lost](../nomicon/stream_loss.md) explains what each [[medium]] loses and what a [[stream]]
  repairs.
- [Python: observing every sample](python_observing.md) reads a value the device measures at each sample.
