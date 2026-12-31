# ww_chorus_decode

> Shows what a capture of a CAN bus with Chorus says: who asks whom for what, and the answers

A message reads as `node 48 -> leg[0]: write joint.torque = 150 mN·m, seq 1`. The names and types come from the bus API's introspection data (`ww_self`); without it the messages read by number.

- `Candump`: reads the lines of `candump -L`. `CaptureSource` is the trait for other sources.
- `Decoder`: takes one `Record` after another and gives the `Event`s, each with a one-line text.
- `Names`: the roles, items, groups and sync points of a bus API.

Messages of several frames are put together. Lost, repeated, broken and foreign frames are events of their own and never stop the decoder. A capture is untrusted input: whatever it holds, the decoder's memory is bounded. Messages whose end has not come take 64 MiB together at most, `Decoder::with_open_max` sets another limit. Above it the oldest ones are given up, each shown as a broken message.

`ww bus decode` is the command for it, see [its page](../../../docs/reference/cli/bus.md#ww-bus-decode).
