---
level: advanced
---

# Keep-trying connections in depth

[When the device goes away](../basic/connection_loss.md) connects the thermometer with `connect_keep_trying()` and
follows it through a reset and an unplug. This page adds several addresses per attempt, other revisions of the
device's API, and the [[hub]].

Think of a phone app on Wi-Fi, a dashboard next to a board that reboots, or a tool started before the device is up.
Each wants a [[client]] that exists at once and connects when the device answers. It also wants the client to connect
again whenever the link goes. `connect_keep_trying()` makes such a client (CLT-75).

```rust
let tv = Tv::config(|c| {
    c.websocket_urls(["ws://192.168.1.95:7590/ww", "ws://tv.tailnet:7590/ww"])
        .keep_trying(KeepTrying::default())
})
.connect_keep_trying()?; // returns at once, connects in the background

let mut events = tv.cmd.connection_events();
while let Ok(event) = events.recv().await {
    match event {
        ConnectionEvent::Connecting { attempt } => show_connecting(attempt),
        ConnectionEvent::Connected { address, .. } => {
            show_connected(&address);
            // observers opened now go on through every later reconnect
            volume = Some(tv.observe_volume(on_change(Duration::from_millis(50))).subscribe().await?);
        }
        ConnectionEvent::Disconnected { .. } => show_offline(),
        ConnectionEvent::Reconnected { .. } => show_back(),
        ConnectionEvent::GaveUp { error } => break,
        _ => {}
    }
}
```

It runs on the caller's tokio runtime and needs one (an error says so otherwise).

## What it does

**The handle at once.** `connect_keep_trying()` returns the [[client]] before any [[connection]]. The first attempt
starts right away, in a task of its own.

**Addresses at once (CLT-80).** Each attempt opens all of the config's addresses at once.
`ClientConfig::websocket_urls([..])` gives them for WebSocket: a LAN address and a VPN one, or a discovered one and a
typed one. `in_process_paths([..])` gives the registered in-process devices. The first address to open (TCP and the
WebSocket handshake) goes on to link setup, and the client drops the others still opening. On a tie the earlier
address wins.

An address that doesn't open within the link setup timeout counts as failed. The timeout is 1 s for WebSocket, or
`ClientConfig::link_setup_timeout` when set. A host gone from the LAN therefore costs nothing while another answers.
When link setup fails on the winner, the other addresses race again within the same attempt.

`connect()` and
`reconnect()` race the same way; `connect_blocking()` races too, without the second race. The winner is the
`address` of `Connected` and `ConnectionState::Connected`. When all fail, the error names each.

**[[Backoff|backoff]].** Between attempts the client waits `KeepTrying::backoff`. It waits `first` after the first
failed attempt, and doubles the wait after each further one up to `max` (`Backoff::NETWORK`: 100 ms up to 5 s). Each
new outage starts from `first` again.

**Calls.** Until the link is up, and while it is down again, every call fails at once with `Error::Disconnected`.
So do calls in flight when the link goes. The client sends none of them again by itself. A call may have reached the
device before the link went, and calls aren't idempotent in general.

**Streams and observers.** After each reconnect, the client restores what was open, the same way as
[`disconnect().keep_streams()` and `Commander::resume_streams()`](../advanced/lossless_resume.md):

- [[Counted|counted stream]] and [[reliable streams|reliable stream]] resume from their [[cursor]].
- It subscribes [[observed|observe]] [[trait levels|trait level]] again (`ObserveEvent::Resumed`).
- It registers [[sinks|sink]] again.

If the link goes again meanwhile, they wait for the next one.

Plain [[streams|stream]] end with the link; open them again after `Reconnected`. Streams and
[[observers|observer]] open only while connected, so open them after `Connected`.

**Stopping.** `disconnect()` stops trying, and dropping the last handle ends everything. `KeepTrying::give_up`
(`None` by default: never) stops after that long without a link, the first connect included. The waiting streams then
end, and `GaveUp` says why.

## Retry now

The [[backoff]] is a guess, and the app often knows better: the network just came back, the screen woke up, or the
user pressed "retry". `Commander::retry_now().await` hurries a [[connection]] that reconnects by itself. That is a
keep-trying one, or one through the [[hub]] ([Through the hub](#through-the-hub)). It says what it did:

| Where the connection is | What happens | Answer |
|---|---|---|
| waiting between attempts | the next attempt starts now; the wait after it is `backoff.first` again | `RetryNow::Attempting` |
| an attempt under way | it is stopped (an address still opening too) and a new one starts at once | `Restarted` |
| connected | a ping goes to the device | `Pinged` |
| not trying: a plain `connect()`, `connect_blocking()`, after `disconnect()` or `GaveUp` | nothing | `NotTrying` |

The ping finds a link whose other end is gone when the [[medium]] fails on it, such as a TCP connection the peer
reset. A silent link goes at the peer timeout as before, after 10 s without a word from the device. A phone that left
the Wi-Fi is such a link. Either way the [[client]] then reconnects the lost link as usual. A stopped attempt is
not an `AttemptFailed`; the new one comes as `Connecting { attempt }` with the next number.

`TotalsSender::retry_now()` reaches the connection its `run` sends on, for [[running totals]]
([chapter](../advanced/totals.md)).

## Events and state

`Commander::connection_events()` is a broadcast receiver of what happens, from the moment it is called:

| Event | When |
|---|---|
| `Connecting { attempt }` | an attempt starts, 1 for the first since the link went (or since the client was made) |
| `AttemptFailed { attempt, error, retry_in }` | it failed, the next comes after `retry_in` |
| `Connected { address, attempts }` | the first connect, at `address` (as `DeviceInfo::location` names it) |
| `Disconnected { reason, reconnecting }` | the link went, `GapReason` says why |
| `Reconnected { gap, attempts, resumed }` | connected again, `resumed` streams and levels went on |
| `GaveUp { error }` | no more attempts |
| `RouteChanged { route }` | the link goes another way now, `Route::Direct` or `Route::Hub` (a live handover, or a reconnect that took another way) |

`Commander::connection_state()` is a `watch` of where the [[connection]] is now. It suits an app that shows the
state rather than following every change, and it can't miss the first ones. The state is
`ConnectionState::Connecting { attempt }`, `Connected { address, route }` or `Disconnected` (not trying). `route` says
whether this program holds the device (`Route::Direct`) or reaches it through the [[hub]] (`Route::Hub`).
`Commander::move_to_hub()` and `Commander::move_to_direct()` change it on request, as
[moving a device to the hub](../advanced/hub_handover.md#moving-a-device-to-the-hub) and
[moving a device back into the program](../advanced/hub_handover.md#moving-a-device-back-into-the-program) describe.

## The device's API

Until the first connect, the [[client]] assumes the device runs the client's own API. A client that speaks several
[[wire lines|wire line]] ([EVO-28](../evolution/multi_line_host.md)) assumes its first one. The first connect learns
the device's API as `connect()` does. It runs link setup, fetches [[introspection]] data when the device's API
differs from the client's, and checks each [[resource]]. Every clone of the handle sees the result.

A device on another wire line than the assumed one ends the trying with `GaveUp`. So does one that comes back on
another line later, after a DFU to a new line. Make a new client for it, or use `Commander::reconnect_as`
([CLT-63](../evolution/multi_line_host.md#reconnecting-onto-another-line)).

## Another revision of the device's API

A device may come back with another API hash on the same [[wire line]]: other firmware, with a [[method]] added or a
type changed. The [[client]] learns its API again, exactly as on a first connect (CLT-81):

1. It fetches the device's [[introspection]] data, unless the client has it.
2. It resolves the [[global trait paths|global trait path]].
3. It checks each [[resource]] against the client's API.
4. It refuses the device when its introspection data names another [[wire version]] than its hello
   (`Error::HelloWireMismatch`).

Every clone of the handle sees the new device from then on (`device_api_info()`, `device_introspect()`). The client
checks calls against its API: a call whose resource changed fails with `Error::IncompatibleResource` before anything
is sent. The client forgets the values of `const` items it read before, and the [[keys|key]] of
[[keyed arrays|keyed array]].

Kept [[streams|stream]], [[observed|observe]] levels and [[sinks|sink]] resume only where their resource still holds
on the new device. Otherwise they end with a warning. A resource holds when both of these are true:

- The client's API still matches the device's at the resource's path, the same check a call makes.
- The device's resource at that path is compatible with the one it had before. A resource that moved to another id
  therefore never resumes onto whatever took its place. An observed level holds when each of its
  [[properties|property]] does.

When the device's API before or now is unknown (introspection off and nothing cached), the client can't tell a moved
resource apart, and nothing resumes. A sink addressed by a trait path resumes: the device finds the trait itself, in
a compatible version. `ConnectionEvent::Reconnected` comes as on any reconnect, and its `resumed` counts what went on.
`Commander::reconnect` and `Commander::reconnect_as` do the same on the same line.

## Through the hub

A [[connection]] through the ww [[hub]] already reconnects by itself
([CLT-40](../advanced/hub_handover.md#reconnect-after-a-hub-restart)). It has its own [[backoff]] (10 ms up to 1 s)
and give-up time (`ClientConfig::hub_reconnect`). A keep-trying connection follows its own settings on every
[[transport]].

## Tests

`tests/keep_trying` runs a generated [[client]] against a generated [[server]] on the simulated WebSocket
([Simulated WebSocket in tests](websocket.md#simulated-websocket-in-tests), `tests_common::start_device_async_ws`).
It runs on tokio's paused clock and checks these cases:

- The server starts after the client, goes away and comes back while an [[observer]] keeps delivering.
- The first address with a server wins.
- The waits between attempts and the give-up time are the configured ones.
- `retry_now()` hurries a waiting [[connection]] and restarts an attempt whose WebSocket handshake never ends. It
  pings a running link and leaves a plain `connect()` alone.
- An address whose handshake never ends doesn't hold the next one.
- A winner that fails link setup leaves the others to race.
- Addresses that all fail do so after one open timeout.

`tests/reconnect_revision` reconnects onto other revisions of the device's API on the same line (CLT-81). It does so
through a keep-trying connection, `Commander::reconnect` and `Commander::reconnect_as`. A [[method]] added resumes
everything. A [[stream]] whose item type changed ends alone, and the client refuses its calls. On `w0`, where ids move,
a call made during the reconnect waits until the new API is known, and never reaches the [[device]] with an old id.
