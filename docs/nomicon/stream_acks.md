---
level: nomicon
---

# Acknowledgements and resends

A [[reliable stream]]'s receiver, the host, tells the sender, the device, what it has. Positions are in units. Grants are
in bytes, since what runs out on the receiving side is memory.

## Three messages

| Sideband                        | Direction         | Meaning |
|---------------------------------|-------------------|---------|
| `Ack { have, backfill, grant }` | receiver → sender | received every unit before `have` (live run) and before `backfill` (backfill run, while there is one); the sender may have up to `grant` bytes of events in flight beyond them |
| `Resend { from, grant }`        | receiver → sender | units from `from` on are missing, in whichever run `from` falls: send again from there |
| `Query { sent, backfill }`      | sender → receiver | "I have sent up to here, where are you?", when out of credit or nothing was heard for a while; answered with `Ack` or `Resend` |

All three carry the whole state, so losing one is harmless: the next one replaces it.

## A resend

The figure shows a device that sends three items, one of which is lost:

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/stream_acks.svg"
<figcaption>Item 1 is lost. The host drops item 2, which came out of order, and asks for a resend from position 1.
The device goes back and sends items 1 and 2 again.</figcaption>
</figure>

1. Item 0 arrives, and the host expects position 1.
2. Item 1 is lost on the link.
3. Item 2 arrives where item 1 was due. The host takes [[events]] of each run in order only, so it drops it.
4. The host sends `Resend { from: 1 }`, once per gap.
5. The device goes back to position 1 and sends item 1 again.
6. Then item 2.
7. The host acknowledges with `Ack { have: 3 }`.

## The device

- It keeps every [[event]] in its store until an `Ack` passes it.
- It sends while the bytes in flight before the next event stay below the grant. A grant smaller than an item therefore
  can't stall the [[stream]].
- It goes back on `Resend`: go-back-N. A `Resend` acknowledges nothing, since with `Explicit` the host may have
  received more than its user code confirmed. The host sends an `Ack` right before it when its position moved.
- With no host, nothing is acknowledged: the store fills, then data is dropped and counted.

## The host

- It accepts [[events]] of each run in order only, drops duplicates and asks for a resend once per gap.
- It acknowledges every half window or 100 ms.
- The window is what the host queues for the [[stream]], 4 MiB by default. A host that doesn't read stops granting, the
  device stops sending and keeps the data in its store, so the host's memory stays bounded.

The `AckMode` decides when data counts as received. By default it is when user code takes an event. With `Explicit` it
is only when user code confirms the event, for example after writing it to disk.

| Timer                                  | Default |
|----------------------------------------|---------|
| a resend is asked again after          | 500 ms  |
| the device queries after silence of    | 200 ms  |
| the first grant                        | 4 KiB   |

## Positions inside an event

An [[event]] of several units, such as a block of samples, has positions inside it. The host can stand at one of them in
two ways. User code confirmed part of a batch (`ack(pos)` with `Explicit`) and resumes from that cursor, or a `Resend`
comes from such a position.

- The device never splits an event. It sends the event that holds the position, whole and with its own `pos`: a store
  reads "the event that holds `pos`, or the first one after it".
- The host takes it without the units it has (`Verdict::Accept { skip }` of [`Receiver`]). A typed
  `PositionedStream` gives it with `pos` and `units` of the new part, and the value is the whole item.
- The same holds for ranges the host had before a resume, which may end inside an event. An event that is all had is a
  duplicate.

## On USB

The link doesn't lose, so `Resend` never happens, and an `Ack` is a few bytes every half window. A [[reliable stream]]
costs almost nothing more than a counted one there, and adds [[backfill]] and bounded host memory.
