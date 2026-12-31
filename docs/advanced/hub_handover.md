---
level: advanced
---

# Handover

Programs that share a device through the [[hub]] depend on it: when the hub goes, their tunnels end. This chapter
shows how they carry on.

First, a program reconnects by itself after a hub restart. Second, a program that holds a device directly can hand it to
the hub when another one wants it. Third, a newer hub takes over from an older one. Each of these is a [[handover]]. The
chapter builds on [Device tunnels](hub_tunnels.md).

## Reconnect after a hub restart

To a program, its [[hub]] going away looks like an unplugged device: the socket ends. A [[connection]] through the hub,
by `connect()` or by `hub_device`, connects again by itself instead, and the program goes on.

- **What triggers it.** The hub exited, crashed or was killed, handed over to a newer one, lent the device to
  another program, or stopped answering. A disconnect the program asks for doesn't.
- **Calls.** Calls in flight fail with `Error::Disconnected`, and so does every call until the link is back. None is
  sent again by itself: a call may have reached the device before the link went, and calls are not idempotent in
  general.
- **Reconnecting.** The [[client]] tries at once, then waits with a [[backoff]] that starts at 10 ms and doubles up to
  1 s between tries. It goes through a hub again, starting one when none runs. Link setup and the version checks run
  as on the first connect. A device on another [[wire line]] than before ends the reconnecting.
- **[[Streams|stream]].** Counted and [[reliable streams|reliable stream]] wait and resume from their [[cursor]].
  [[Observed|observe]] levels are subscribed again, and [[sinks|sink]] are registered again, as
  [resuming a stream](lossless_resume.md) describes. The device keeps its
  streams' sessions while the hub is gone, so only what didn't fit its store is lost. Plain streams end with the link,
  as on an unplug: open them again after `Reconnected`.
- **Giving up.** After `ClientConfig::hub_reconnect(Some(give_up))` without a link, 60 s by default, the client stops.
  Time the device is lent doesn't count. `hub_reconnect(None)` turns reconnecting off.

The program hears about it from `Commander::connection_events()`, which a
[keep-trying connection](../basic/connection_loss.md) uses too. `Disconnected` carries a `GapReason` that says why:

| `GapReason` | Why the link went |
|---|---|
| `Lost(why)` | the socket ended, an IO error, or the peer timeout |
| `HubHandover` | the hub handed over to a newer one |
| `Lent` | the hub lent the device to another program |
| `HandedToHub` | this program handed a device it held directly to the hub |
| `MovedFromHub` | this program moved the device from the hub into its own process |
| `DeviceOverrun(overrun)` | the device sent more than its host has room for; `None` when the hub ended the link over it |
| `Disconnect(reason)` | the hub or the device ended the link for another reason |

Measured on Linux (`tests/hub_reconnect`, `kill.rs`), with calls in flight all the time and a [[counted stream]] open,
the hub was killed with `SIGKILL` twice. Each time the client was back in about 90 ms with a hub it started itself, and
the stream went on from where it was. The calls in flight failed with `Disconnected`, and none reached the device twice.

## Polite handover

A program may hold a device directly because it opened it before the [[hub]] took an interest. It can then hand the
device to the hub when another program wants it. The other program then doesn't fail with "busy": both go on through the
hub.

- **Who hands over.** `ClientConfig::allow_handover(bool)` decides. By default the [[client]]'s kind decides. Command
  line tools, notebooks and tests hand over. GUIs and services don't: they hold a device for long, and a pause buys them
  nothing. It works only where the holder can reconnect through the hub: `connect()`, not `connect_blocking()`, and a
  `HubMode` other than `Direct`.
- **The holder's socket.** While it holds the device, a direct holder listens on
  `<runtime dir>/ww/holders/<key>.sock` and names that socket in its lock file. A holder that refuses listens too, so
  that it can say no and who it is.
- **Asking.** Before it opens a device, `connect()` looks for a direct holder. With a hub running or startable, it
  asks the holder to hand the device to the hub. Without a hub nobody is asked, and the open fails as busy, naming
  the holder.
- **Handing over.** The holder's [[event loop]] lets go of the device, keeping its [[streams|stream]], and answers
  `Released`. The
  asker reaches the device through the hub, and the holder reconnects through the hub by itself, as after a hub
  restart, with `GapReason::HandedToHub`. Calls in flight fail with `Error::Disconnected`.
- **Refusing.** A holder that doesn't allow it answers `Refused` with its [[client meta]] and keeps the device. The
  asker's connect fails naming it:

```text
ipc:/tmp/dev.sock is held by rePort, pid 4711, Gui, roman@pc1, direct, since 14:02:03 UTC; asked to hand the
device to the ww hub, it doesn't hand it over (kind Gui): close it, or let it hand over
(ClientConfig::allow_handover(true))
```

This is a release and reopen. On Linux, with a device simulated in a process on a [[local socket]], the holder's
pause was 4.6 ms median. The pause runs from the link going to its stream resumed through the hub. On a full-speed
USB board it was 9.7 ms median, and every call in flight or made during the pause failed.

## Live handover

On Linux, a direct holder asked to hand its USB device to the [[hub]] hands over its live link instead of closing it.
The hub goes on with the same link, and the device sees no reconnect: no new link setup, no `Disconnect`. The holder
goes on through a tunnel to the hub with the same seqs. Its calls in flight are answered once and its
[[streams|stream]] go on. The program sees a pause of a few milliseconds and one `ConnectionEvent::RouteChanged {
route: Route::Hub }`, with no `Disconnected` or `Reconnected`; `ConnectionState::Connected` names the new route.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/handover.svg"
<figcaption>A live handover. The holder pauses its link, sends the hub what the link and the USB medium hold, and lets
go of the interface. The hub takes the interface and drives the same link; the holder goes on through a
tunnel.</figcaption>
</figure>

1. **Connect.** The holder connects to the hub's API on a task of its own, while its link runs on.
2. **Pause.** Its [[event loop]] holds new [[requests|request]], sends what it has, and cancels its USB reads. What the
   device sends after that waits in the device.
3. **Prepare.** The holder sends the hub the link's residual. That is its token, the device's info, the next seq and the
   requests in flight, and the open streams and [[observed|observe]] levels. The residual also carries what the USB
   [[medium]] keeps between [[frames|frame]]. The hub checks it and reserves the device, so no other program opens it
   meanwhile.
4. **Let go.** The holder releases the USB interface and drops its lock file, so the asker hears `Released`.
   Releasing an interface sends nothing on the bus.
5. **Commit.** The hub opens the device, takes the interface and starts its event loop with the residual's link,
   without a link setup.
6. **Switch.** The holder opens a tunnel that names the adoption. The tunnel takes the device's place in the holder's
   event loop, which keeps its seqs and what waits for answers. Nothing is sent again.

The residual has two parts, so that nothing about the link depends on the medium it ran on. The link residual is the
same on every medium. The medium residual is bytes only a medium of the same kind decodes. The hub refuses a kind it
can't open the [[device key]] with.

A live [[handover]] needs a hub with the same minor version of `wire_weaver_client` as the holder, since the residual is
that crate's internal state. On other OSes, for other media such as RTT, and with `WW_LIVE_HANDOVER=off` in the
holder's environment, the handover is the release and reopen above.

A mount slot can check which API a request was built for. A holder with [[streams|stream]] or observed levels in such a
slot asks the hub with a method of its own, `Adopt::prepare_in_slots`. A hub built before that method would lose them.
It refuses while the holder still has the device, and the handover is a release and reopen.

| What happens | Result |
|---|---|
| The hub refuses: another version, the device busy, an older hub | the holder takes the device back and hands it over by release and reopen |
| The hub goes before it answered the prepare | the holder goes on directly, nothing lost; the asker hears `Failed` |
| The hub goes in the commit, before it holds the interface | the holder takes the lock file and the interface back, nothing lost |
| The holder goes after the prepare | the reservation goes with its connection |
| The holder goes during or after the commit | after 5 s without its tunnel, its requests are dropped and its streams closed |

On a full-speed USB board with 20 calls in flight all the time, a live handover took 16.7 ms median. No call failed,
and the holder saw no `Disconnected` or `Reconnected`. The same board by release and reopen lost 104 to 2068 calls per run.

## Moving a device to the hub

A program can hand the device it holds directly to the [[hub]] itself, without another program asking. A GUI does
this when the user wants a command line tool next to it, for example. `Commander::move_to_hub()` starts the hub when
none runs and hands the device over the same way: live where the device and the OS allow it, by release and reopen
otherwise. The program keeps its client and its [[streams|stream]].

```rust
--8<-- "tests/hub_reconnect/tests/device_move.rs:move_to_hub"
```

The move needs no `ClientConfig::allow_handover`, since the program asks for it itself. It needs a connection that can
reconnect through the hub: one made with `connect()`, not `connect_blocking()`. It works with `HubMode::Direct` too:
that mode decides how the program connects, not where it may move its device later.

The call returns once the link goes through the hub, and at once when it does already. A live move shows one
`RouteChanged { route: Route::Hub }` event, and its calls in flight are answered. A move by release and reopen shows
`Disconnected { reason: GapReason::HandedToHub }`, `Reconnected` and `RouteChanged`, and its calls in flight fail with
`Error::Disconnected`. When the hub doesn't take the device, the call fails with `MoveError::Stayed` and the program
goes on holding it directly.

## Moving a device back into the program

The reverse move takes a device that the program reaches through the [[hub]] into its own process. A GUI does this
when the user closed the tools that used the device next to it, for example. On Linux, a USB device's live link comes
back, as in a [live handover](#live-handover) in reverse. Elsewhere, and when the live move can't go ahead,
`Commander::move_to_direct()` asks the hub to give the device to the program by release and reopen:

1. The hub refuses when another program has a tunnel to the device, and names those programs. The device stays in the
   hub.
2. It takes a lent [[claim]] on the device, so that no other program opens the device through the hub during the move.
3. It closes the device, then ends the program's tunnel with the reason "moved".
4. The program's [[client]] opens the device directly and resumes its [[streams|stream]], as after a reconnect.
5. The call returns once the link goes directly to the device, and releases the claim.

```rust
--8<-- "tests/hub_reconnect/tests/device_move.rs:move_to_direct"
```

The program sees `Disconnected { reason: GapReason::MovedFromHub }`, `Reconnected`, and `RouteChanged { route:
Route::Direct }`, and its calls in flight fail with `Error::Disconnected`. The call returns at once when the link goes
directly already. A move that another program blocks fails with `MoveError::InUse`, and the program goes on through the
hub:

```text
other programs use the device through the ww hub: other pid 4711 (Cli)
```

The move needs a connection that can open the device itself: a USB device, a simulated one, or an exclusive device on a
[[local socket]]. A connection made with `ClientConfig::hub_device(key)` names the device only by its hub key, so it
can't move the device back.

### Live move back

The live move back takes over the hub's link to the device: the device sees no reconnect, the program's calls in
flight are answered once, and its [[streams|stream]] and [[observed|observe]] levels go on. The program sees one
`RouteChanged { route: Route::Direct }` event, with no `Disconnected` or `Reconnected`. It runs for a USB device or a
simulated one, on Linux:

1. **Pause.** The program's [[event loop]] holds new requests and sends what it has to the tunnel. It counts the
   messages it wrote to the tunnel.
2. **Ask.** The program calls the hub's `Claims::give_live` with the device key and that count. The hub refuses as
   `Claims::give` does, and also when the program has more than one tunnel to the device.
3. **Drain.** The hub waits until its tunnel forwarded all the messages the program wrote. Then its event loop pauses
   the device's link, lets go of the USB interface, and ends.
4. **Answer.** The hub answers with the link and medium residual, and with the device seq of each of the program's
   requests in flight. It closes the tunnel with the reason "moved" and keeps a lent [[claim]] on the device.
5. **Read.** The program reads the tunnel to its end: answers the hub forwarded before it paused arrive first.
6. **Open.** The program opens the device from the medium residual and takes over the hub's token and seqs. What waits
   for an answer under a tunnel seq now waits under the device seq. A request the hub answered by itself fails with
   `Error::Disconnected`.
7. **Resume.** The program sends the requests it held, observes its levels again, and releases the claim.

| What happens | Result |
|---|---|
| The hub refuses the live move: an older hub, a second tunnel of the program, a busy link | the device moves back by release and reopen |
| The hub refuses the move itself | the call fails as above, and the program goes on through the hub |
| The program can't open the device after the hub let go of it | the program reconnects directly, as after a lost link |

The live move back needs a hub with the same minor version of `wire_weaver_client` as the program, since the residual
is that crate's internal state. With `WW_LIVE_HANDOVER=off` in the program's environment, the device moves back by
release and reopen.

## Version skew

Programs on one PC are built at different times, with different WireWeaver releases, and share one [[hub]]. Three
layers keep that working, each under the [evolution rules](../evolution/crate_layers.md#the-hub-and-version-skew):

1. **The preamble** is frozen ([the bytes of a connection](hub_tunnels.md#the-bytes-of-a-connection)), so any program
   and any hub can exchange their versions and a clear refusal.
2. **The envelope.** The hub reads only what is around a user API: link messages and the envelope of
   [[requests|request]] and [[events|event]]. A program says its [[generations|generation]] in the preamble. The hub
   serves it when its link, [[wire format]] and API model generations are the hub's own. A generation counts only
   breaks, so a newer hub keeps serving older programs. The user API itself is end to end between program and device,
   checked as without a hub.
3. **The hub's own API** evolves like any API: a program newer than the hub gets `Unimplemented` for [[methods|method]]
   the hub doesn't have yet.

A hub that doesn't serve a program's versions answers status 4. The program's `connect()` fails with
`Error::HubRefused`, naming both sides and what to do:

```text
…/hub.sock: the ww hub 0.6.0 doesn't serve this program's ww_link 0.5.0 and ww_client_server 0.2.0: rebuild this
program with WireWeaver 0.6.0 or newer (it is built with 0.5.0), or stop the hub (`ww hub stop`) and connect directly
with WW_HUB=off while it is stopped (ww hub 0.6.0)
```

The program doesn't fall back to opening the device directly then: the hub holds it, so the open would only find it
busy.

## Handover to a newer hub

Only a strictly newer [[hub]] replaces an older one. So the hub on a PC converges on the newest one and never flaps
between two. It happens in two cases:

- A program connects to a device through the hub and can host a newer hub.
- `ww hub replace` is run. It names the old and the new version and process id. While a program has a level armed or
  holds one through the hub, it refuses and names that program, unless `--force` is given.

Commands that only look (`ww list`, `ww hub status`, `who`, `armed`, `holds`) never replace the hub. They warn that it
is older and name `ww hub replace`. `ww hub stop` stops the hub that runs. When a program starts a new hub while
`ww hub stop` waits, it says that the old one stopped and which one runs now.

What survives a handover: every arming and hold ([Arming](arming.md), [Holds](holds.md)), for the hub tells the
device nothing and each program reconnects by itself and goes on. What goes safe: a level whose time is shorter than
the gap, since the device's deadline runs on meanwhile, and every level of a program that doesn't reconnect
(`connect_blocking`), at its deadline.

1. A program that can host a hub newer than the one running takes `hub.start.lock` and starts itself with
   `WW_HUB_SERVE` and `WW_HUB_HANDOVER` set.
2. The new hub listens on a socket of its own and asks the running one to hand over.
3. The old hub checks that the new one is strictly newer. It then stops accepting, tells the registry's listeners,
   closes every [[connection]] with the reason `HubHandover`, closes its devices and exits.
4. The new hub takes `hub.lock` and moves its socket into place.
5. The programs reconnect to it by themselves, with `GapReason::HubHandover`.

The start lock is held through all of it, so a program reconnecting in the meantime waits for it instead of starting a
third hub. A hub that can't hand over answers `Unimplemented`: the new one exits and the old one keeps serving.

## Where to go next

- [Claims](hub_claims.md): [[resources|resource]] one program has to itself, and lending a device to a program that
  isn't WireWeaver.
- [Captures and who holds a device](hub_captures.md): the lock files a holder writes, and who connects.
