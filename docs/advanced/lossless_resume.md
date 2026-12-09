---
level: advanced
---

# Resuming a stream

A host stops listening for many reasons: the program restarts, the laptop sleeps, the cable is pulled. A
[[reliable stream]]'s device keeps recording into its store meanwhile. Resuming opens the [[stream]] again from a saved [[cursor]],
and the device sends what it kept since. This page closes the recording after its first block, records more, and
resumes.

## Saving the cursor and closing

[`examples/capture/examples/resume.rs`] opens the recording with explicit acknowledgements, receives the first block
of a burst and saves the [[cursor]]:

```rust
--8<-- "examples/capture/examples/resume.rs:close"
```

After `close()` nobody listens. The analyzer goes on recording into the same session, and its store keeps every
block the host hasn't acknowledged.

## Resuming

Each counted or [[reliable stream]] gets a `<name>_resume(cursor)` call besides its open call. It continues the session
with the arguments the [[stream]] was opened with on the device, so it takes no arguments and returns no answer:

```rust
--8<-- "examples/capture/examples/resume.rs:resume"
```

```sh
cargo run -p capture --example capture_resume
```

```text
--8<-- "docs/generated/capture/resume.txt"
```

`StreamEvent::Resumed` comes first and says where the stream goes on: its `session` holds the device's session and
where the live and backfill runs start. Its `session.ended` field is `None` here. The device may have started another
session since, because the stream was opened again or the store was lost. Then `ended` names the [[cursor]]'s old
session, and positions start over in the new one.

## The newest data first

The blocks don't arrive in order of position. A resumed [[reliable stream]] has two runs, each delivered in order:

- the [[live run]] starts at the newest item the device has, and goes on with everything new;
- the [[backfill]] run goes from the [[cursor]] up to where the live run started.

The device sends live items first, and backfill items with what the link has left. Take a data logger with six
hours on its SD card. It shows its current readings on a dashboard as soon as the laptop connects, while the backlog
arrives beside them. In the output, the block at 192 is the live run's first; the blocks at 64 and 128 are the backfill.
When the backfill reaches the live run, `StreamEvent::BackfillDone` says so, and the two runs are one again.

Each item's `run` says which run it is in. A dashboard reads only `Run::Live`; a [[recorder]] takes both and writes each
block at its position. `split()` gives a handle per run, when the two are read by different tasks.

A [[counted stream]] resumes too. It keeps nothing, so a resume brings no backfill. Its first item reports what the host
missed as a [[gap]], as in the run on [Positions, gaps and cursors](lossless_positions.md#a-run-with-two-gaps).

## When the cursor is too old

A store holds only so much. The [[cursor]] may point before the oldest item the store still has. Then the
[[backfill]] starts at the oldest one, and the units before it come as a [[gap]] of cause `Store`. A [[recorder]] that
saw such a gap knows exactly which part of its recording the device could no longer give.

## Across a reconnect

A program that keeps running while its [[connection]] drops doesn't need to save the [[cursor]] itself.
`disconnect().keep_streams()` keeps the [[stream]] handles open: they see `StreamEvent::Disconnected`, not the end.
`Commander::resume_streams()` on the next connection resumes each from its cursor, and the same handle goes on with
`Resumed` and whatever the device kept meanwhile.

## Where to go next

- [The motor controller](../examples/motor_demo.md), the next page, shows the whole demo that this part's [[observing]]
  chapters measured.
- [Python: streams that lose nothing](python_streams.md) records and resumes the same analyzer from Python.
- [Stream stores](../nomicon/stream_stores.md) explains what a device keeps for a resume in its [[stream stores]].
  [Where stream data gets lost](../nomicon/stream_loss.md) explains why a resend is per [[stream]].
