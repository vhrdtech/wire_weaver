---
level: advanced
---

# Positions, gaps and cursors

A [[counted stream]] tells the host what it missed by numbering what it sends. This page explains the numbers: units
and positions, the [[gaps]] the host finds between them, and the [[cursor]] a host keeps to continue later. [[Reliable streams]]
number their items the same way, so everything here holds for them too.

## Units and positions

A [[counted stream]] counts [[stream units]], not items. What a unit is, the [[stream]]'s documentation says, and the device
says how many units each item has when it sends it. The analyzer's `edges` stream has one unit per item, an edge.
Its `samples` stream counts samples: a block of 64 samples is one item of 64 units.

The [[stream position]] of an item is the number of units sent before it in the stream's session. Each item
carries the position of its first unit and its number of units, so the next item starts at the position plus the
units. A position is a `u64`, and the wire carries only the bytes it needs.

Counting units rather than items keeps every position exact. A protocol decoder can say "the frame starts at byte
4711 of this capture". When the device drops raw data before it ever became an item, the [[gap]] still says how much is
missing.

## Gaps

The host compares each item's position with the one it expects. When they differ, units are missing, and the host
reports a [[gap]]: where it starts, how many units it spans, and its cause.

- **Device**: the device dropped the units. Its buffer overflowed, a [[reliable stream]]'s store was full, or no host had
  the [[stream]] open. The device counts such units and sends the count in front of its next item, so the host knows the
  gap is the device's.
- **Link**: the units went out, and never arrived. This happens on a [[medium]] that loses [[datagrams]], such as UDP. A
  reliable stream gets them sent again; a [[counted stream]] only reports them.
- **Store**: a reliable stream's store no longer had them for a resume.
- **Host**: the host's queue for the stream was full, because the program didn't read.

An item that starts before the expected position was received already. The host drops it and counts it as a
duplicate.

## A run with two gaps

The figure is a run of the analyzer's `edges` [[stream]] over simulated UDP, from the test
[`examples/capture/tests/it/positions.rs`]. The device records six bursts. The [[datagram]] that carries the second
burst's four edges, and the answer to its `record` call, is lost on the way. The fourth burst has 12 edges, and the analyzer sends at most 8 per burst.
After it the host closes the stream, saves where it was, and opens it again from there after the fifth burst.

<figure class="vz-figure" markdown="0">
--8<-- "docs/generated/capture/positions.svg"
<figcaption>Positions of the <code>edges</code> stream. Above, the edges of each burst on the device, on blue
where it sent them and on amber where it dropped them. Below, what the host saw: received edges as dots, and the two
gaps it reported.</figcaption>
</figure>

The host saw these [[events]]:

```text
--8<-- "docs/generated/capture/positions.txt"
```

The first [[gap]] is the lost datagram. The edges after it start at 7, not at 3, and nothing in front of them
explains the jump. The host therefore reports 4 units lost on the link.

The second gap is the device's. Four edges were over the
burst limit, and four more came while no host had the stream open. The device counted all eight, and its first item
after the resume said so.

## Sessions and cursors

A [[stream session]] is one run of it with one meaning of its positions. Positions start at 0 when
the session starts, and the device numbers each session. A session starts when a host opens the [[stream]]. It ends
when a host opens the stream again, because the units may mean something else now, here a new sample rate. It doesn't end when
the link goes down.

A [[cursor]] is a session and a position in it: everything before the position was received. A host that saves data
saves the cursor with it. Opening the stream again from that cursor continues the session where the host left it,
which [Resuming a stream](lossless_resume.md) shows. A cursor of a session that has ended starts with the new
session instead, and the host is told.

The device keeps counting while the host is away. A [[counted stream]] keeps nothing, so after a resume its first item
reports what the host missed as a [[gap]], as in the run above. A [[reliable stream]] sends those items from its store.

## Where to go next

- [The device side](lossless_device.md) shows the state that does this numbering on the device.
- [Where stream data gets lost](../nomicon/stream_loss.md) explains where on the way data goes, per [[transport]].
  [Timestamps of stream events](../nomicon/stream_timestamps.md) explains the device's times in each item's
  [[head]].
