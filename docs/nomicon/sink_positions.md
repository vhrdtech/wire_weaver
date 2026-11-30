---
level: nomicon
---

# Positions wrap at 256 MiB

Both sides count positions in `u64`, so a session has no size limit. On the wire a position is sent modulo 2^28,
`ww_stream::sink::POS_MODULUS`: the most a `UVlq32` holds in 4 bytes.

## Reading a wrapped position

With `extend_pos()`, the receiver takes the full position nearest to the one it expects. It looks from 2^27 behind it
to 2^27 ahead, in serial number arithmetic as in TCP. A value of 2^28 or more is no position. The device drops such a write
(`SinkVerdict::Invalid`), and the host ignores such an [[event]].

That reads every position right as long as it is less than 2^27 away from what the receiver expects.

## What keeps it so

Two limits keep the distance small:

- What the host has in flight never exceeds the device's buffer in bytes, and at most `ww_stream::sink::MAX_WINDOW`:
  64 MiB, a quarter of the modulus.
- It never has more than `MAX_WINDOW` units in flight either. The host enforces it since it names the units, and
  refuses an item of more.

`SinkCredit::new` and `sized_for` refuse a larger buffer, a compile error in a `const`. `try_sized_for` and
`set_capacity` return `SinkCreditError::BufferTooLarge`.

One window on either side of the reference takes half the modulus. The other half is the margin for a late packet, a
duplicate held back on UDP. Such a packet looks like a write from ahead, a gap answered with a `Resend`, only when it
arrives more than 64 Mi units late. It looks like the expected write only when exactly a multiple of 256 Mi units
late. That is far beyond how long a [[datagram]] lives on a network, and ordered links (USB, RTT, WebSocket) never deliver
a late packet at all.

## One modulus everywhere

The modulus is the same on every link and fixed by the protocol. Nothing is announced at the open, and there is
nothing to configure.
