---
level: nomicon
---

# Where stream data gets lost

[Streams that lose nothing](../advanced/lossless.md) shows what the host sees of a lost run of data: a gap with a
position, a size and a cause. This page follows a [[stream]]'s data from its producer on the device to user code on the
host. It names every place where the data can disappear. It also says which [[medium]] loses what, and why the framework resends
per stream and not in the [[link layer]].

## The path

Data passes eight stages on its way. The first and the last stages hold the user's own code.

```text
producer ─► device buffer ─► event loop ─► framer ─► medium ─► host transport ─► event loop ─► stream queue ─► user code
(DMA, ISR)  (the user's ring) (ww_device)             (USB...)   (nusb, socket)    (client)      (per stream)
```

Four things lose data:

- **The producer's buffer overflows.** A producer, such as a DMA transfer or an interrupt, cannot wait, so it drops
  data. This happens on every [[medium]]. The buffer overflows when the [[stream]]'s rate is above what the link
  carries. It also overflows while a flash erase or a long [[handler]] keeps the device's event loop busy, and while no
  host is connected.
- **The medium loses it.** What the medium does depends on the [[transport]], as the table below shows.
- **The link goes down.** Whatever sat in buffers on the way is gone, and so is whatever the producer makes until the
  host is back.
- **The host's queue is full.** User code does not read, and the stream queue on the host overflows.

## Each medium

| Medium | The medium itself | Where losses happen |
|---|---|---|
| USB bulk or interrupt | CRC and retries in hardware, flow control by NAK: no loss. | The producer's buffer, an unplug, a device reset, USB suspend, a host process that exits. |
| RTT | RAM rings, no corruption. A chunk that does not fit is retried, then the link goes down. | The producer's buffer (a probe polls at its own pace), a detach. |
| UDP | Datagrams are lost, repeated and reordered. A message split over datagrams is dropped whole when one piece is lost. | Any datagram, the producer's buffer, the link going down. |
| WebSocket | TCP: no loss while connected, backpressure blocks the device. | The producer's buffer, whatever is in flight when the connection drops. |
| In-process | None. | The producer's buffer. |

A [[counted stream]] makes each of these losses visible with its size and place. A [[reliable stream]] also repairs the
losses of the link and keeps data on the device while it has room.

The kind of a [[stream]] is part of the API, visible in [[introspection]] as `ApiItemKind::StreamFn { delivery, .. }`. It is
chosen in the [[API crate]], see [choosing a kind](../advanced/lossless.md#choosing-a-kind).

## With each transport

| Medium | Counted | Reliable |
|---|---|---|
| USB, RTT, WebSocket, in-process | Device drops and link-down gaps are exact. | Nothing is lost while the store has room. After a reconnect the backlog arrives, the live data first. The host's memory is bounded. |
| UDP | Link losses, duplicates and reordering are detected too. | Go-back-N repairs them. Acknowledgements carry the whole state, so losing one is harmless. |
| CAN, UART (planned) | As UDP. | As UDP. Keep events small: a message split over frames is lost whole. |

## Why resending is per stream

Resending is not done in the [[link layer]]. A link that resends would hold latest-value [[streams]] back behind one lost
[[datagram]], so a fresh reading would wait for an old one. It could not keep data across a reconnect or a reboot, since
the link forgets with the [[connection]]. And it would not know about data that the device dropped before the link ever saw
it.

A stream knows its own positions. It resends exactly what the host is missing, from a [stream store](stream_stores.md)
that outlives the connection, and nothing for the streams that need no repair.
