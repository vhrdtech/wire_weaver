---
level: nomicon
---

# Lost and broken frames

A link can lose, repeat or corrupt frames, and a device can restart in the middle of a message. `FramedRx` reads
every case without losing its place. After each of the cases below, the [[framer]] is back in a clean state, and the next
valid message is decoded normally.

| What the receiver sees | What it does |
|---|---|
| A `Continue` with no `Start` in progress | Skips the rest of the frame, which the `Continue` spans anyway. |
| An `End` with no `Start` in progress | Skips as many bytes as its remaining length says. Only that message is lost; the rest of the frame is decoded. |
| A `Continue` or `End` whose remaining length is not the expected one | A frame in between was lost. The partial message is dropped. |
| A `Full` or `Start` while a message is assembled | An `End` was lost. The partial message is dropped, the new one is processed. |
| The user kind changes inside a message | The partial message is dropped. |
| A `Start` or `Continue` that does not extend to the frame's end, an `End` that does not fit its frame with the checksum and tail, or a message larger than the receive buffer | Skipped. |
| A checksum mismatch | Only that message is dropped, the rest of the frame is decoded. |
| A bad tail | The frame cannot be trusted: the message is dropped and the rest of the frame is skipped. |
| A head or payload of a `Full` message cut between two `stage` calls | Kept and completed by the next `stage`. This is a stream medium, such as a UART read byte by byte. |

A checksum mismatch on a split message means that a frame of it was lost or reordered, or that bytes were corrupted.
The heads that follow still say where the next message starts, and a corrupted head fails its own checksum.

With [several senders](../advanced/framer.md#several-senders), the receiver reads each sender's frames in its own
slot, so the cases above apply per sender. A frame from a sender without a slot takes the least recently heard slot
that holds no partial message. When every slot holds one, a frame without a prefix takes a slot only for a `Start`:
its whole messages are read in place, and a `Continue` or `End` is skipped. A frame with a prefix always takes one. The
receiver then drops the least recently heard sender's partial message and counts it as evicted. A slot whose message
the receiver already delivered counts as free.
`abort(key)` drops one sender's partial message on the medium's word, and the receiver counts it as aborted.

With a [frame prefix](framer_prefix.md), the receiver drops duplicated, late and stale frames before any of this. A
gap in the frame counter then drops a split message in progress at once.

[The framer chapter](../advanced/framer.md#checksum-and-tail) shows a 20 byte message over CAN received whole and with
one frame lost.
