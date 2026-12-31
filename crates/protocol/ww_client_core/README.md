# ww_client_core

> The host side of a WireWeaver link, without IO, a clock or allocation

A client is the side that sends requests to a device. This crate holds the rules every client follows, on a PC and in
firmware alike: how a link starts, how both sides know the other is still there, and how it ends. It reads no clock and
touches no medium. The caller passes the time in, writes what the crate asks for and hands it the messages that arrive.

| Part       | What it does                                                                         |
|------------|--------------------------------------------------------------------------------------|
| `LinkTx`   | says what to send: the hello and its retries, link setup, pings, disconnect, flushes |
| `LinkRx`   | reads link messages: version checks, stale messages of an old session, peer timeout  |
| `Requests` | matches answers to who waits: sequence numbers, deadlines, late and queued answers   |

The two halves share nothing, because a PC runs them on two tasks. Firmware owns both and passes messages between them
directly. The request table keeps its entries where the caller says: `Maps` that grow on a PC, `Arrays` of a fixed size
in firmware. `wire_weaver_client` is the PC client built on them.

See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture and
[documentation](https://vhrdtech.github.io/wire_weaver) for the step-by-step guide.
