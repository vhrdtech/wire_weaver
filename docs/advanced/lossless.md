---
level: advanced
---

# Streams that lose nothing

A plain [[stream]] sends each item once and forgets it. [Streams and sinks](../basic/streams.md) showed what that
means: an item lost on the way is gone, and nobody is told. That suits a sensor whose newest value is all that
matters, but not a [[recording]].

A logic analyzer that records a burst of samples needs every sample, in order. A host that decodes a serial protocol
from it needs to know exactly where a piece is missing, or it decodes garbage.

WireWeaver has two more kinds of stream for such data. A [[counted stream]] numbers everything it sends, so the
host learns exactly what it missed, where, and on which side. A [[reliable stream]] does that too. The device also
keeps what it sent until the host confirms it. A loss on the link or a host that goes away then loses nothing.

This chapter shows both from Rust. It shows how to declare them, what the device does, what the host reads, and how a
host picks up where it left off.

## The example: a logic analyzer

The chapter's device is the logic analyzer of `examples/capture`. It has eight digital inputs and records bursts of
samples on [[request]]. Its API, in [`examples/capture_api/src/lib.rs`], has one [[stream]] of each kind:

```rust
--8<-- "examples/capture_api/src/lib.rs:streams"
```

`samples` is a [[reliable stream]] with a configuration. Opening it sets the sample rate and the input whose edges the
analyzer reports, and the device answers with the rate it really records at. Each item is a block of up to 64
samples, one byte per sample. `edges` is a [[counted stream]] of the changes of that one input. `record` asks the
analyzer to record a burst into both.

`#[counted]` above `stream!`, or `counted` in `#[stream(T, ..)]`, makes a stream counted; `reliable` makes it
reliable. The kind is part of the API, so every [[client]] and tool knows it. The item types carry none of it. The
framework puts the position of each item in a small [[head]] in front of it, and `Edge` stays plain data.

The configuration and the edge are ordinary types with typed numbers:

```rust
--8<-- "examples/capture_api/src/lib.rs:config"
```

```rust
--8<-- "examples/capture_api/src/lib.rs:edge"
```

Start the simulated analyzer in a terminal of its own, and leave it running while you read. The host programs of
this chapter connect to it:

```sh
cargo run -p capture --example capture_sim
```

## Choosing a kind

What a [[stream]] costs grows with what it promises:

| | Plain | Counted | Reliable |
|---|---|---|---|
| Each item has a position | no | yes | yes |
| A loss is reported, with its size and cause | no | yes | yes |
| The device resends what the link lost | no | no | yes |
| Kept on the device while the host is slow or away | no | no | while its store has room |
| Extra bytes per item | 0 | 1 to 8, more with a time | the same |
| Device state | none | a few counters | counters and a store |

Choose by what a missing piece costs:

- A plain stream fits when only the newest value matters: a motor controller's state at 1 kHz, where an old value
  is worthless.
- A [[counted stream]] fits when a [[gap]] is acceptable but must show where it is: measured data, telemetry over UDP,
  the edges of an input.
- A reliable stream fits when every item must arrive: logs, and recordings whose decoders can't recover from a gap.
  It also fits data loggers that record with no host connected.

How much a [[reliable stream]] keeps, and where, is the device's choice, not the API's. One device keeps 8 KiB in RAM,
another days of data on an SD card, behind the same API.

## In this chapter

1. [Positions, gaps and cursors](lossless_positions.md): how a [[counted stream]] numbers what it sends, and what the
   host learns from the numbers.
2. [The device side](lossless_device.md): the state each [[stream]] keeps, sending and storing, and the event loop.
3. [Reading on the host](lossless_host.md): [[events]], acknowledgements and counts.
4. [Resuming a stream](lossless_resume.md): picking up from a saved [[cursor]], the newest data first.

[Python: streams that lose nothing](python_streams.md) reads the same analyzer from Python.
