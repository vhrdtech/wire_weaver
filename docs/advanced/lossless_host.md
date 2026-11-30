---
level: advanced
---

# Reading on the host

The generated [[client]] opens a counted or [[reliable stream]] as it opens a plain one, and returns a
[`PositionedStream`] instead of a plain [[stream]]'s handle. Its [[events]] carry the positions of the
[previous page](lossless_positions.md), and its [[gaps]] say what was lost. For a reliable stream, it also decides
when the device may forget what it sent. This page records a burst and reads the edges with two host programs, run against
the simulated analyzer.

## Opening and receiving

[`examples/capture/examples/record.rs`] opens the recording, asks for a burst of 300 samples and receives the blocks.
`samples(config)` takes the [[stream]] function's argument, and `.call()` returns its answer together with the stream's
handle:

```rust
--8<-- "examples/capture/examples/record.rs:open"
```

The first `?` is for a call that failed on its way, the second for the analyzer's refusal, `CaptureError`.
`recv_event()` waits for the next [`StreamEvent`]. An item comes as `StreamEvent::Item`, with the position of its
first unit, its units, the device time of its first unit, its run and the value:

```rust
--8<-- "examples/capture/examples/record.rs:receive"
```

Run it while the simulated analyzer runs:

```sh
cargo run -p capture --example capture_record
```

```text
--8<-- "docs/generated/capture/record.txt"
```

The analyzer records at 8 MHz. Its 24 MHz clock divides to that rate, the nearest below the 10 MHz asked for. The
blocks are 64 samples apart in position. At 8 MHz, 64 samples take 8 µs of device time. Each sample reads as a
counter of the samples, so the first byte of each block is its position modulo 256. The `Live` field is the block's run, which
matters only for a resume ([Resuming a stream](lossless_resume.md)).

`recv()` returns only the values, without positions, and skips the [[gaps]]. It suits a reader that needs the data but
not where it is.

## Acknowledging

A [[reliable stream]]'s device keeps each item until the host acknowledges it. By default the [[client]] acknowledges an
item as soon as `recv_event()` or `recv()` hands it to the program. If the program crashes before it saved the item,
the item is lost although the device had it.

`.ack_mode(AckMode::Explicit)` when opening changes that. An item then counts as received only once `ack(pos)`
confirms everything before `pos`. The record program acknowledges each block after printing it. A [[recorder]] would acknowledge
after writing it to disk, so that a crash in between loses nothing. The device still has the block, and a resume
fetches it.

The client doesn't hold more of a reliable stream than its window, 4 MiB by default and set with `.window(bytes)`.
When the program doesn't read, the device stops sending and keeps the rest in its store. The host's memory stays
limited, and nothing is lost.

## Where you are, and what happened

`cursor()` is the [[cursor]] to resume from: the session, and the position before which everything was received
(counted) or acknowledged (reliable). `stats()` returns a [`StreamStats`], the units received and lost by cause:

```rust
--8<-- "examples/capture/examples/record.rs:stats"
```

A [[recorder]] saves the cursor with its data. The last two lines of the output above are these: the session is 1, the
first the analyzer numbered, and all 300 samples arrived.

## A gap in a counted stream

[`examples/capture/examples/edges.rs`] reads the `edges` [[stream]]. Input 0 changes at every sample, so a burst of 100
samples has 99 edges. The analyzer sends only the first 8 edges of a burst:

```rust
--8<-- "examples/capture/examples/edges.rs:edges"
```

A `StreamEvent::Gap` names the position where the loss starts, the units missing and the [`wire_weaver_client::Cause`]:

```rust
--8<-- "examples/capture/examples/edges.rs:print"
```

```text
--8<-- "docs/generated/capture/edges.txt"
```

The 91 edges past the limit still took positions 8 to 98 on the device. The host learns of them with the next item,
the first edge of the next burst, at position 99 on the host. A [[counted stream]] keeps no store, so they can't be fetched again.
Still, the program knows exactly which part of the burst is missing.

A counted stream's host side holds a queue of items the program hasn't read. When it is full, the [[client]] drops what
comes and reports it as a [[gap]] of cause `Host`.

## More on the handle

- `split()` gives one handle per run, each in order: a dashboard reads the [[live run]], a [[recorder]] both.
- `close()`, or dropping the last handle, closes the [[stream]] on the device.
- `<name>_status()` reads whether the stream is open, its session and positions and how full its store is.
- The [[dynamic client]] opens these streams with `DynResource::positioned_stream`, Python with `open()` on the stream
  ([Python: streams that lose nothing](python_streams.md)).

## Where to go next

[Resuming a stream](lossless_resume.md) opens the [[stream]] again from a saved [[cursor]].
