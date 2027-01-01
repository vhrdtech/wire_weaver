# Changelog

## Unreleased

### Fixes

- A program that quits before its claim is granted no longer keeps the device claimed until the hub restarts (SRV-34).
- A hub that a program started logs to `hub.log`, at most 1 MiB, filter `WW_HUB_LOG`; the file stayed empty (SRV-13).
- A program attaches to its CAN bus again when the hub gets another node id there; it kept the old one (CBUS-27).
- The table of node ids follows a program's `set_node_id` only once the board is heard there (CBUS-27).
- A board whose CAN bus the hub has open stays free for other programs: both share the hub's connection (CBUS-22).
- A CAN bus whose adapter is a node of another bus is refused; the hub waited for itself (CBUS-22).
- A program that observes a replaced module again gets no values of the new one before it is refused (SRV-129).
- Programs that open a stream of a newly mounted API at once share it; each restarted it for the other (SRV-129).
- A stream the device ends while a client opens it again still opens, also for the clients that waited (SRV-29).
- Introspection of a mount slot reaches the mounted API; the hub answered with the device's own API (SRV-29).
- A stream whose only client leaves before the device answers its open is closed on the device (SRV-29).
- A level disarmed without a seq stays listed as armed until the device confirms the end (SRV-122).
- A level whose disarm fails after its program left is ended as lost (SRV-122).
- A level that ended before a refused repeated arm is no longer listed as armed (SRV-122).
- A refusal of a program's very first request to a device is no longer lost (SRV-29).
- A long request from a slow client no longer ends its tunnel after 10 s (SRV-120).
- A device that floods the hub loses its link, and its programs hear `GapReason::DeviceOverrun` (SRV-113).
- A client that floods the hub or leaves its answers unread loses its own tunnel, not the device (SRV-113).
- The hub hears a CAN node that joins right after it opened the bus (CBUS-22).
- The hub closes its CAN buses before it lets go of their adapters, so an adapter gets its settings back (CBUS-22).
- A CAN bus stays open for its nodes, and counts as closed only once its interface is let go (CBUS-22).
- A CAN node with a steered clock no longer keeps its bus open for the 30 min of a USB device (CBUS-22).
- A device the hub is closing opens again without "held by another program", and stays listed (SRV-29).
- The hub answers introspection with its own API, so `ww.hub()` in Python works on any PC (SRV-109).
- The hub decodes a device's API on a blocking thread: its other devices go on while snapshots load (SRV-106).
- The hub closes its CAN buses before it exits, so a `ww_can` channel gets its configuration back (TR-40).
- A USB device without a serial number is opened by its key `usb:<vid>:<pid>@<bus>-<ports>`, the one at that port, not any board of its VID:PID (STD-139).

### Features

- The programs of a CAN bus follow the hub when it leaves its node id to another host (CBUS-27).
- Programs share a stream or an observed level in a mount slot only when built for the same API (SRV-129).
- Holds, armed levels and claims work through a mount slot that checks which API a request was built for (SRV-129).
- The hub reads commits that name the load of their mount slot, and passes them on unchanged (SRV-129).
- After a live handover the hub closes and shares streams in a mount slot with the API they were opened for (SRV-129).
- `Armed::tell` answers `NoSuchLevel` where the hub has the device's API and no `Arming` is there (SRV-122).
- An `arm` is refused by another program's claim at, above or under the level; pings and disarms pass it (SRV-122).
- `arm`, `ping` and `disarm` at a shared time or in a multi request are refused at once (SRV-122).
- A disarmed level stays in the way of claims until the device answered (SRV-122).
- Captures have zeros in place of the arming id, once the program told the hub of the level (SRV-122).
- A program that told the hub of a level it arms is disarmed as lost when its connection closes (SRV-122).
- A program that leaves the hub loses its holds on the device at once (SRV-118).
- A claim or a lend is refused where another program has a hold; the holder's requests pass any claim (SRV-118).
- Requests such a program still had queued are dropped before its hold ends (SRV-118).
- A hold goes on through a handover, a restart and a new connection of its program (SRV-118).
- A claim or a lend of a device that takes nothing meets its holds without waiting for the device (SRV-118).
- A claim respects a hold with a long time after a handover: the hub asks the device for its terms (SRV-118).
- A write that waits in the hub while the hold of its program ends is refused, not sent after the safe state (SRV-118).
- That check counts the time the PC slept, and the innermost hold over each item decides, as in the client (SRV-118).
- The registry names the board of a USB device whose API id does (SRV-112).
- The hub shares a CAN bus between programs: it owns the interface, the allocator and the time (CBUS-22).
- The registry keys a node of a shared CAN bus `can:<bus>:<unique id>`, kept when its node id changes (CBUS-22).
- `serve_in_process` serves the hub's API to clients of the same process, for tests and simulators (CBUS-22).
- The registry names an open CAN node's product, API and serial (its unique id when it tells no serial).
- Key `can:<bus>:<node>` opens a node of a CAN bus attached in the hub's process (TR-6).
- `Claims::give_live` drains the caller's tunnel, pauses the device's link and gives it back live (CLT-98).
- `Claims::give` closes a device and ends the caller's tunnels as moved, refusing while other programs use it (CLT-97).

### Breaking

- The hub names and ends no holds any more: a program arms a level through `ww_arming::Arming`, shown by `Hub::armed` (SRV-118).
- Requests after the end of an arming are refused with "its arming ended", not "its hold ended" (SRV-122).
- Tunnels carry answers on Data2 and `DeviceLoopback`: update the hub with its programs (EVO-113).
- A program hosting the hub links no TLS stack; it fetches snapshots only with `wire_weaver_client`'s `snapshot_fetch` on (SRV-28).

### Fixes

- A claim's program name is cut at 64 bytes, a detail's text cap, not 32 (SRV-98).
- A client on a named pipe is registered with its process id, as on a unix socket (SRV-71).

### Documentation

- A README.

### Features

- The device registry fills `DeviceEntry::short_name` from a USB device's API id (API-81).
- A call of an `#[effect(read)]` method passes another program's exclusive or shared claim, as a read (API-58).
- Serves its API on `wire_weaver_server` (SRV-67): streams flow while calls run, deadline and cancel honored, exit tells clients why.

- The hub refuses a client's `RequestKind::Cancel` (SRV-47) as it refuses an unknown kind: its seq is the client's, and no device behind the hub reads one.
- Answers a preamble of an unknown target kind with `Status::UnknownTarget` and a named service with `UnknownService` (TR-19), instead of closing.
- `HubHost` and `main_if_hub_with(HubHost)`: the program hosting the hub gives it its capture host; `main_if_hub()` is `main_if_hub_with(HubHost::default())`, a hub that records nothing.
- Captures (SRV-64): `CaptureHost`, `HostCapture`, `HostWatch`, `Saved`, `SavePath` and `HubConfig::captures`; the hub serves `ww_hub_api::Captures` through the host (`NotAvailable` without one), taps a device only while a capture of it exists (opened for it and kept open), maps each forwarded request to its client as it goes out, checks `save` paths (absolute, no `.`/`..`, existing directory, new file only, created with `O_EXCL | O_NOFOLLOW`, mode `0600`) on a blocking thread, removes the file of a failed save, discards a capture that ends unsaved, and ends every capture at exit after running saves. One allow-list says what each caller may do: a relaying hub only starts and stops, within a quota; `discard` and `set_ram_max` need a part in the capture. Every host call is caught and never made under the registry's lock, which survives a panic; `HostCapture::tap_lost` hears of a tap that panicked. A capture's end waits for its running save; at exit new captures and saves are refused, saves get `HubConfig::saves_exit_wait` (`SAVES_EXIT_WAIT`), and `run_blocking_with` doesn't wait for a hung one. A connection that ends by a panic still leaves. A slow watch only makes its cursor fall behind, never the device. Client ids stay below 2^31, so a request's tag always names its client.
- Serves clients by generation (EVO-23): a client that says its generations in the preamble is served when its link, shrink_wrap and API model generations are the hub's own (or in `window.rs`'s generation windows), whatever its versions, and refused with status 4 naming the layer otherwise. A client from before the generations is judged by its `ww_link` and `ww_client_server` versions as before; the version windows are gone (they were empty).
- A client through the hub gets the device's `ImageFacts` in its `DeviceInfo` (SRV-56), as on a direct link.

### Fixes

- `SavePath::remove_created` (SRV-64) keeps a duplicate of the file it made open, so its inode can't be reused by a later file at the same path before the check runs, as a filesystem that frees inode numbers right away (ext4, not tmpfs) could let happen.
- A client that connected before the hub's idle check is served: the accept loop prefers accepting to the idle check and counts a connection at accept, not once its task first runs, so the hub can't exit idle with a client in its accept queue.
- `Adopt::commit` answers within `wire_weaver_client::adopt::ADOPT_COMMIT_TIMEOUT` (10 s, CLT-44), with an `Open` error when opening the device takes longer.
- A request kind the hub doesn't know reads as `RequestKind::Unknown` now (SRV-60); claims refuse it as before, when it didn't decode.
- Reads and builds request and event paths as `ww_client_server::ResourceIndex`es (STD-115, `ww_client_server`'s breaking change); the bytes are the same.
- `ClockSync::devices` could still list a device just closed (SRV-31): `device_closed` stops its steering task with `JoinHandle::abort`, which only cancels the task at its next `.await`, so a publish already in flight (the status watch ticks every few ms) could insert a fresh entry right after the close removed it. Each steering task now carries the generation it was started with and checks it, under the same lock as the insert, before publishing; a superseded task's publish is a no-op instead of resurrecting the entry. Found by `clock_sync::the_hub_steers_and_keeps_the_device_open` flaking under CPU load.
- A tunnel fronts the device with the device's wire version (EVO-25): a generated client on another wire line is refused by the hub as by the device itself, a dynamic one connects.
- Reads and builds `Observe` requests with their body as a `RefBox` / `Box` (SRV-54, `ww_client_server`'s breaking change); merged observe requests are the same bytes as before.
- `Adopt::prepare` takes `wire_weaver_client::adopt::HandoverOwned` (the link residual and the medium residual, CLT-44): the medium residual's kind must be the device key's medium, and its bytes are checked by that medium before the slot is kept.
- `registry().devices()` lists a lent device as `DeviceState::Lent` with its claim (SRV-32), not as free: a borrower such as probe-rs writes no lock file.

### Breaking

- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- `HubConfig` has the fields `captures` and `saves_exit_wait`: a struct literal needs `captures: None` (or a host) and `saves_exit_wait: SAVES_EXIT_WAIT`.
- `HubConfig` has the new field `resolver` (EVO-80): the snapshot resolver of the hub's device connections, `Resolver::global()` from `from_env()`. Struct literals need it.
- A claim's refusal (SRV-34) is the common error `InUse { by }` (`ErrorKind::Common`, STD-16) for every item, instead of a `Common(InUse)` value of the item's own error type and a `UserStr` for items without one: the hub no longer needs the device's API model to refuse, and clients read it as `CallError::Common` / `Error::common()`.
- `HubConfig` has the new field `adopt_attach` (CLT-44, `ADOPT_ATTACH_ENV`, 5 s by default): struct literals need it.
- `HubConfig` has the new field `version` (the version the hub answers with and compares in a handover; `HUB_VERSION` from `from_env()`), `Exit` the variant `Handover`. Struct literals and exhaustive matches need them.

### Features

- Request priority through the hub (CLT-50): the priority nibble passes the seq rewrite unchanged, an urgent request is flushed to the device at once, and an observe the hub merges for a client keeps that client's priority.
- Live link handover (CLT-44): `ww_hub_api::Adopt` is served. `prepare(snapshot)` checks a direct holder's link
  snapshot (the same `wire_weaver_client` minor, a medium that fits the device key, the device not open in the hub
  nor lent) and keeps the device's slot, so nobody opens it meanwhile; it goes with the API connection. `commit(id)`
  opens the device going on with the link (no link setup), the holder's tunnel joined with its requests in flight,
  streams and observed levels, and waits `HubConfig::adopt_attach` for that tunnel (preamble `adopt` id) before
  taking the holder as gone. A tunnel sends its queued events only once its client's link is up.
- Device key `usbsim:<socket path>`: a simulated USB device on a local socket (`wire_weaver_client::usb_sim`).
- The hub's own connections to its devices don't steer by themselves (`ClientConfig::clock_sync(false)`, CLT-46):
  the hub steers them with its sync (SRV-31). Clients reaching a device through the hub leave the steering to it
  (`Phase::ThroughHub`). The hub uses `wire_weaver_client::clock_sync` (`serves_host_sync`, `rate_key` moved there)
  instead of the `ww_clock_sync` crate; `HubConfig::sync_options` is the same type.
- Device key `ipc:<socket path>`: a device another process serves on a local socket (`wire_weaver_client::local_socket::device`: a simulator, host-emulated firmware), opened with `ClientConfig::ipc_path`; it outlives the hub.
- Handover to a newer hub (SRV-30): `Hub::handover(socket)` is served (was `Unimplemented`): the hub checks the version the hub on `socket` answers its preamble with, refuses one that isn't strictly newer (`HandoverError::NotNewer`; `Unreachable` when nothing answers), then stops accepting (its socket goes at once), sends `Event::Handover` to the registry's listeners, closes every tunnel and API connection with `DisconnectReason::HubHandover`, closes its devices and exits with `Exit::Handover`, releasing `hub.lock`. `Bound::take_over(config)` is the other side: listens on a socket of its own, asks the running hub to hand over, takes `hub.lock` and moves its socket into place (rename on Unix, the pipe created anew on Windows), `TakeOverError` when it can't; `serve()` does it when started with `HANDOVER_ENV`. An exiting hub waits up to 500 ms for its connections to send what they still have. `strictly_newer(a, b)`.
- Version window (SRV-30): a connection whose preamble names `ww_link` or `ww_client_server` versions the hub's build doesn't serve (compatible by SemVer with its own, or in the window it keeps after a breaking release) is answered `Status::Versions` (4) and closed; a client that doesn't say (preamble version 1) is served as before.
- Device-wide exclusive and lending (SRV-32): `Claims::lend` served, the device closed with its tunnels told why (`Disconnect(Other(DISCONNECT_LENT))`) and only then answered, new tunnels refused with `Status::Lent`, `take` and others' claims refused naming the lend, the device opened again on return when the hub held it (kept if it was taken). Claims with a ttl now expire as the hub runs, not only when someone asks. A root claim (or a lend) pauses clock steering of the device (`steering_paused`, used by SRV-31's steering).
- Clock sync in the hub (SRV-31): every device the hub opens that serves `ww_timebase::Clock` with `host_sync` (found in its introspection data at any path) is steered onto this PC's UTC by a `ww_clock_sync::ClockSync` on the hub's own connection, with the hub as the steerer (`ww hub`, its pid, a random id) and the rate cache in the state dir; a steered device stays open for `HubConfig::sync_linger` (30 min, `WW_HUB_SYNC_LINGER` seconds or `forever`) after its last client left instead of `linger`. New `HubConfig` fields `sync` (`WW_HUB_SYNC=off`), `sync_linger`, `sync_options`, `state_dir`. Serves `ww_hub_api::ClockSync`: `devices`, `set_enabled`, `linger`, `stats`. While a program holds the whole device (a root claim or a lend, SRV-32) the device is still read but not steered (`SyncPhase::Paused`); claims coming and going wake the steering at once.
- `main_if_hub()` answers `--hub-version` (prints `HUB_VERSION`, exits) and registers the executable with `wire_weaver_client::hub::register_self_hosting`, so a client can start the hub from the app itself (CLT-39). `SERVE_ENV` is `wire_weaver_client::hub::SERVE_ENV`; `client::HubClient` is `wire_weaver_client::hub::HubClient` re-exported.

- `Hub::status` served (TOOL-17): who started the hub (`WW_HUB_STARTED_BY`, else the parent process's name on Linux), idle exit, seconds until it exits or of a `keep`, open connections. `Registry::devices` fills location, label and API hash.
- New crate (SRV-28): the ww hub process. `serve(HubConfig)` / `Bound::bind` + `run`: one hub per user
  (`hub.lock`), the local socket in the runtime dir with the `WWHB` preamble picking the hub API or a device, the
  `ww_hub_api` server per connection (info, keep, shutdown, registry of devices, holders and clients, events), exit
  after `idle_exit` without connections; `main_if_hub()`, `client::HubClient`.
- `run_blocking()` / `run_blocking_with(config)` serve on a one-thread tokio runtime: a message through a tunnel
  passes several tasks, and on one thread each hand-over is a task switch instead of a wake of another thread
  (fewer µs per round trip, measured with `tests/hub/examples/hub_loopback.rs`). The lock files are listed on a
  blocking thread.
- Device tunnels (SRV-29): a connection whose preamble names a device (`usb:<vid>:<pid>:<serial>`, `rtt:<probe serial>:<chip>`, or `inproc:<path>`
  for a device served in the hub's process) gets a link endpoint that answers like the device (its `DeviceInfo`,
  `LinkSetup` checked by `ww_device::DeviceLink`). The hub opens the device on demand with one `wire_weaver_client`
  event loop for all its tunnels (lock file `mode = hub`), forwards requests with seqs of its own and puts each
  client's seq back on the answers, opens a stream on the device for its first client and closes it after the last,
  sends stream data to the clients that opened the stream, merges observe settings, answers introspection from a
  cache, queues at most 1 MiB of stream data per client (dropped and counted beyond), and closes the device
  `HubConfig::linger` (30 s, `WW_HUB_LINGER`) after its last client left. `Registry::take(key)` opens a device and
  keeps it; `Registry::devices` shows the hub's devices as `Open` with their tunnels, events `Opened` / `Closed`.
  The hub reads only seq, path and kind of what it forwards, never a user API.
- Per-resource claims (SRV-34): the `claims` group of the API (`claim`, `release`, `claims`, `Claimed` / `Released`
  events). What can be claimed comes from the device's introspection data (`#[claim]`, `#[shares]`, `#[label]`),
  fetched by the hub itself; while a client instance holds a claim, the hub answers other clients' calls and writes
  at or under its path with `Common(InUse { by })` in the item's error type (an error event without one), without
  reaching the device; reads, streams and observe stay open unless the claim is `observe`. Claims belong to the
  client instance (`ClientMeta` instance id) and go with its last connection or at their ttl.
