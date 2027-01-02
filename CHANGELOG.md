# Changelog

The history of WireWeaver as a whole, from its first YAML sketches to today, newest first. For the exact changes of
a released or upcoming crate version, read that crate's own `CHANGELOG.md` (`wire_weaver/`, `wire_weaver_core/`,
...; shrink_wrap's, the ww_base crates' and the ww_stdlib crates' are in their own repositories): they are the authoritative record from 0.4.0 on. This file summarizes, per
version or era, what was added and changed, and which ideas first appeared there and are still part of WireWeaver.

The project changed names several times: AML (2017-2019, before git), vhapi (2020), vhL with xPI and vhl-stdlib
(2021-2023), and wire_weaver with shrink_wrap since May 2024. The version strings below are the workspace versions
from `Cargo.toml` at the time; only 0.4.0 was published to crates.io.

## [Unreleased]

## [0.33.7] - 2027-01-02

- JSON and TOML read back a ratio in tenths or thousands as they wrote it, `35e-1` (INT-14). See `ww_json`.
- The slot of the first CAN bus no longer waits for the preparation of the others (TR-55). See `ww_device`.

## [0.33.6] - 2027-01-01

- A CAN slot waits for one held frame to come back on each bus, not for all (TR-51). See `ww_device`.

## [0.33.5] - 2027-01-01

- Receiving on redundant CAN buses takes a quarter fewer instructions on a Cortex-M0+ (TR-49). See `ww_device`.

## [0.33.4] - 2027-01-01

- A request lost between the hub and a CAN node holds others back for 2 s, not 10 minutes (TR-37). See `wire_weaver_client`.
- Settings on an STM32H7 are read without a HardFault after a power-on with the data cache off (SRV-19). See `ww_ecc_flash`.

## [0.33.3] - 2027-01-01

- A hub that a program started logs to `hub.log`, held to 1 MiB (SRV-13). See `ww_hub`.
- Less flash for a CAN bootloader: discovery alone, settings reader, blocking FDCAN (CBUS-2). See `ww_device`, `ww_settings`, `wire_weaver_can_mcan`.

## [0.33.2] - 2027-01-01

- `ww api check` compares a transparent generic of a third crate across its versions (EVO-67). See `wire_weaver_evolution`.
- Streams, credit sinks and observers work by a global trait path, also as a connection's first request (CLT-23). See `wire_weaver_client`.
- The dynamic client, `ww` and Python find a renamed resource by its oldest name too (CLT-137). See `wire_weaver_client`.

## [0.33.1] - 2027-01-01

- The text of an approval shows the bytes sent to a sink of bytes, not "not readable" (SRV-93). See `wire_weaver`.

## [0.33.0] - 2026-12-31

- Breaking: requests to one CAN board return its answer as a typed error (CBUS-27). See `wire_weaver_client`, `ww_chorus`.
- A device can be locked against lasting changes, off by default (CBUS-26). See `wire_weaver`, `wire_weaver_core`, `ww_chorus`, `ww_device`.
- Breaking: a node's bit rate set alone is undone after 4 s unless confirmed (CBUS-25, EVO-121). See `ww_chorus_api`, `wire_weaver_client`.
- A node can take the bus's time from listed leaders only, and refuse large steps (CBUS-25). See `ww_chorus`, `ww_device`.
- Several hosts on a CAN bus settle node id and roles; one false message moves nobody (CBUS-27). See `ww_chorus`, `wire_weaver_client`.
- The client builds with the feature `uart` alone again (TR-7). See `wire_weaver_client`.

## [0.32.2] - 2026-12-31

- Waiting tasks no longer fill all places in optimized builds, which ended calls with `NoFreeSlot` (CLT-130). See `ww_device`.
- `ww_registry` names the exact_units it is built from. See `ww_registry`.

## [0.32.1] - 2026-12-31

- Takes exact_units 0.3.4 and ww_base 818ca93: new units, less flash for unit names; snapshots saved again.
- Receivers without the schedule drop copies that a block held back on redundant CAN (CBUS-23). See `ww_link`, `ww_device`.
- Redundant CAN no longer keeps a CPU core busy in some optimized builds (TR-49). See `ww_device`.

## [0.32.0] - 2026-12-31

- STM32H7: reading flash through `EccSafeFlash` no longer leaves all interrupts off (SRV-19). See `ww_ecc_flash`.
- A late older hello no longer fails link setup: the client greets again (CLT-124). See `ww_client_core`, `wire_weaver_client`, `ww_device`.

## [0.31.1] - 2026-12-31

- The crates moved from the root into `crates/model`, `protocol`, `device`, `host` and `tools`; names and versions stay.
- A link through the hub that goes while `connect()` learns the device is reconnected (CLT-40). See `wire_weaver_client`.
- Two rare races around the end of an arming are closed (SRV-122). See `wire_weaver_client`, `ww_hub`.
- The `sketch_rp2` example has a USB serial number and a `bootloader` call (SRV-125). See `ww_sketch`.

## [0.31.0] - 2026-12-31

- A type that leaves with a removed enum variant needs no new wire line any more (EVO-120). See `wire_weaver_evolution`.
- The hold requests are gone: programs arm a level through `ww_arming::Arming` (SRV-118, EVO-119). See `ww_device`, `ww_client_server`, `wire_weaver_client`.

## [0.30.1] - 2026-12-31

- A board stays free for USB programs while the hub has its CAN bus open (CBUS-22). See `ww_hub`.
- `ww hub` commands no longer print log lines; `-v` or `RUST_LOG` shows them. See `wire_weaver_cli`.
- `connect_keep_trying()` could stay at `Connecting` for ever on a multi-threaded runtime (CLT-75). See `wire_weaver_client`.
- After a reconnect to other firmware, requests wait until the client knows its API (CLT-81). See `wire_weaver_client`.
- Streams and sinks wait for the next reconnect when the link goes while they reopen (CLT-23). See `wire_weaver_client`.
- Closing a link while a mount view learns its API no longer warns of an unusable API (SRV-129). See `wire_weaver_client`.

## [0.30.0] - 2026-12-31

- `WW_HUB=off` now keeps `ww dfu` and rework commands away from the hub (SRV-32). See `ww_plugin`.
- A server leaves `+observe` properties out with `not_observed` (SRV-132). See `wire_weaver_derive`, `wire_weaver_core`.
- A property that gains `+observe` is a new wire revision, not a break (EVO-118). See `wire_weaver_evolution`, `wire_weaver_client`.
- `link_setup_timeout` covers local sockets and the ww hub too (CLT-30). See `wire_weaver_client`.
- A connect no longer searches all of Cargo's folders for a device's bundle first (INT-22). See `wire_weaver_client`.
- `ww hub replace` hands over to a newer hub; other commands only warn (SRV-30). See `wire_weaver_cli`.
- `ww` takes every key `ww list` shows as a device (TOOL-50). See `wire_weaver_cli`.
- An authorization hook sees through a slot inside a mounted API: items, effects, arguments and modules (SRV-130). See `wire_weaver`.
- A client of a mounted module hears its stream end, also after another client closed it (SRV-81). See `ww_device`.
- One client's failed link to a forwarded slot no longer loses the other clients' staged values (SRV-129). See `wire_weaver_server`.
- A mounted module's stream goes on until its last client closes it or is gone (SRV-81). See `ww_device`.
- Tests of clients on tokio's paused clock no longer fail now and then on a loaded PC (CLT-50). See `wire_weaver_client`.

## [0.29.0] - 2026-12-31

- `ww call` into a mount slot reached the device's own item with the same id (TOOL-41). See `wire_weaver_cli`.
- Redundant CAN takes less CPU time to receive: an empty bus costs one short look (TR-49). See `ww_device`.
- A ping of an armed level needs less stack; the book has what arming costs (SRV-122). See `ww_device`.
- Clients name the API a mount slot's requests were built for, once the slot counts its loads (SRV-129). See `wire_weaver_client`.
- A mount view works inside another mount view and ends with the slot it is in (SRV-129). See `wire_weaver_client`.
- A cancel of a request that waits for a mounted backend is answered at once (SRV-78). See `wire_weaver_server`.
- Python raises `SlotChanged` when a mount slot holds another API now, and `ww` says so (SRV-129). See `wire_weaver_py`.
- The ww hub keeps programs built for different modules of a mount slot apart (SRV-129). See `ww_hub`.
- Breaking: a mount slot that counts loads answers `MountChanged` to requests without its API's tag (SRV-129). See `ww_client_server`.
- Breaking: requests in process into a slot name its API with `for_api`, `for_tag` or `in_mount` (SRV-129). See `wire_weaver`.
- A commit of staged values lost with a reload or a link fails with their names (SRV-129). See `wire_weaver_client`.
- The model of redundant CAN covers stops and slots, and found two faults in their order (TR-49). See `models/redundant_can`.
- An API built at start streams numbers in batches, and clients observe its properties (SRV-124). See `ww_registry`.
- A sketch builds for a Raspberry Pi Pico or Pico 2, over USB or a debug probe (SRV-125). See `ww_sketch`.
- C firmware registers all number types, texts, enums, methods with arguments, and streams over three mediums (SRV-126). See `ww_registry_c`.
- `ww api trait` turns a prototype's API into a crate (SRV-128). See `wire_weaver_cli`.
- `ww` writes a temperature as it shows it: `setpoint = "25 °C"` (CLT-134). See `ww_quantity`.
- A firmware can build its API at start with a few calls, without a macro (SRV-123). See `ww_registry`.
- A prototype serves clients beside its blocking loop (SRV-125). See `ww_sketch`.
- C firmware and Arduino sketches register variables and functions as an API, a first part (SRV-126, SRV-127). See `ww_registry_c`.
- A mount view learns a reloaded API whole when two callers ask at once (CLT-84). See `wire_weaver_client`.
- Python reads, writes, calls and streams the resources of an API mounted in a slot (TOOL-49). See `wire_weaver_py`.
- The dynamic client, promises and blocking programs arm levels; recorded messages show no arming id (SRV-122). See `wire_weaver_client`.
- The hub refuses an arm that a claim forbids, and late ones; captures show no arming id (SRV-122). See `ww_hub`.
- `ww arm`, `ww hub armed` and `ww hub disarm`; `ww lifecycle` works on armed levels (SRV-122). See `wire_weaver_cli`.
- In Python `with level.arm(who)` arms a level (SRV-122). See `wire_weaver_py`.
- Firmware clients, async and blocking, arm a level of another board (SRV-122). See `ww_device`.
- Bench supply arms its channels; the book has a main arming page and one for holds (SRV-122).
- Generated clients arm a level with `arm(who)`; the hub lists armed programs and disarms lost ones (SRV-122). See `ww_hub_api`.
- **Breaking:** `ww_arming` is on `w1`: ages, step results and three reasons for a loss; rebuild device and host together (SRV-122).
- A TLA+ model checks how redundant CAN merges its buses: `just model-redundant-can` (TR-49). See `models/redundant_can`.
- An STM32G0 on two CAN buses loses fewer received frames while its interrupts run long (TR-51). See `ww_device`.
- Redundant CAN loses no split message when a reader is behind and one bus lacks frames (TR-49). See `ww_device`.
- A redundant CAN bus that is back waits longer for a busy one: fewer lost values (TR-49). See `ww_link`.
- Redundant CAN keeps the frames that no bus sent when a bus leaves while another lags (TR-49). See `ww_device`.
- Redundant CAN delivers no frame twice that one bus sent right before its bus-off (TR-49). See `ww_link`.
- After a crash of the hub a client comes back without a wait of 15 s (CLT-40). See `wire_weaver_client`.
- A CAN node with filters drops no new frame as a repeat; nothing changes on the wire (TR-57). See `ww_link`.
- The CAN interrupts of STM32 nodes take up to 10 % less time; nothing changes on the wire (TR-51). See `wire_weaver_can_mcan`.

## [0.28.1] - 2026-12-29

- A Chorus node on CAN wakes only for the groups it is in: `CanFilters::of_node` (CBUS-24). See `ww_link`.
- An STM32G0 with CAN slots loses few received frames in its controller; nothing changes on the wire (TR-51). See `ww_device`.
- CAN drivers on a Cortex-M0+ keep interrupts masked for half the time; nothing changes on the wire (TR-51). See `ww_device`.
- A timer and DMA can start a node's CAN slots; nothing changes on the wire (TR-55). See `wire_weaver_can_mcan`, `ww_device`.

## [0.28.0] - 2026-12-29

- **Breaking:** drivers with `can::hold::Hold` call `go_on` until it says false, and implement `read` and `forget` (TR-51). See `ww_device`.
- The start of CAN slots can set itself by the controller's timestamps (CBUS-23). See `ww_device`, `wire_weaver_can_mcan`.
- A node on several CAN buses loses no frame when one receive queue is far behind (TR-49). See `ww_device`, `ww_link`.
- `ww bus schedule` shows a bus's cycle and each node's slot counts (CBUS-23). See `wire_weaver_cli`, `ww_chorus_api`.
- STM32G0 and H7 firmware holds CAN frames back for a schedule (TR-51, TR-53, TR-54). See `wire_weaver_can_mcan`.
- A node on several CAN buses sends its slots on all of them and counts their fate (CBUS-23). See `ww_device`.

## [0.27.3] - 2026-12-28

- A CAN frame of priority 7 can call a function of STM32 firmware in an interrupt (TR-52). See `wire_weaver_can_mcan`.
- On a bus with such a stop function, all nodes and hosts need a version after 0.27.2 (TR-52).
- A node sends values in the slots of its bus's schedule, so far simulated (CBUS-23). See `ww_device`.
- A bus API declares a time-triggered schedule, and firmware gets its slots in a `const` (CBUS-23). See `ww_can_schedule`, `wire_weaver_core`.
- A CAN node can hold its waiting frames back for a schedule, so far on the simulated bus (TR-51).
- A stop passes the waiting frames of its CAN node, and survives a reset or a bus-off (TR-53). See `ww_device`.
- A CAN node drops published values that waited longer than a limit (TR-54). See `ww_device`.
- The CAN time sync has priority 6, was 7: old and new nodes mix (CBUS-5). See `ww_chorus`.
- A CAN node shows how long its frames wait for the bus, by priority (TR-50). See `ww_device`, `wire_weaver_can_mcan`.
- Redundant CAN keeps new frames after a stall of over 35 minutes without timestamps (`ww_link`, TR-49).
- Takes ww_base 78e6c9c: constant answers with a `Quantity` compile in firmware with only some number types (SRV-121).

## [0.27.2] - 2026-12-28

- Redundant CAN drops a frame that waited unread in one bus's queue while later ones passed (`ww_link`, TR-49).

## [0.27.1] - 2026-12-27

- `ww api check` accepts a new path of a unit inside a `Niched` value (`wire_weaver_evolution`, EVO-17).

## [0.27.0] - 2026-12-27

- **Breaking:** takes exact_units 0.3.1 and ww_base with it; a crate that names exact_units needs 0.3 too.
- A node sends every CAN frame on two or more buses, and goes on when one breaks (TR-49). See `ww_device`.
- A Chorus node on several CAN buses follows the time and passes it to a bus without a leader (TR-49).
- The book explains redundant CAN, and story `05_two_cables` shows it (TR-49).
- Constant answers made at build time: firmware links no encoder for them (SRV-121). See `wire_weaver`, `wire_weaver_core`.
- Trait `ww_arming::Arming`: outputs go to declared safe values when their program stops pinging (SRV-122). See `ww_device`.

## [0.26.0] - 2026-12-27

- **Breaking:** needs shrink_wrap b46d206 or later: firmware that only serves lists no longer links their decoder (SW-94).
- A ring of observe cells in a `static` no longer takes its own size in flash (API-50). See `ww_stream`.
- Firmware with `+batched` properties takes 2.9 to 7.7 KB less flash, same bytes sent (API-52). See `ww_stream`.

## [0.25.0] - 2026-12-27

- `holds = false`: a firmware that takes no holds pays nothing for optional ones (SRV-118). See `wire_weaver_derive`.
- Holds take 9 KB less flash in Portwright, 15 KB without two parts that are now optional (SRV-118). See `ww_device`.
- `ww api check` warns when a variant takes the last number of an enum (EVO-115). See `wire_weaver_evolution`.
- A server with a held level that has no writable property compiles without a warning (SRV-118). See `wire_weaver_core`.

## [0.24.0] - 2026-12-27

- **Breaking:** a hand-written `lifecycle::Level` needs a `key`; generated servers have it (SRV-118). See `wire_weaver`.
- Firmware lists its open holds, tells its last action and takes a hold time chosen by a person (SRV-118). See `ww_device`.

## [0.23.0] - 2026-12-26

- A long message on a slow byte stream no longer ends the connection (SRV-120). See `wire_weaver_server`, `wire_weaver_client`.
- Book: a page on holds and safe values, shown on the bench supply, whose channels can be held (SRV-118).
- Holds on trait levels: a device writes declared safe values when the holding program ends or is lost (SRV-118, API-85).
- Generated servers refuse actuating requests without a required hold and know their safe values (API-85). See `wire_weaver_core`.
- Rust, dynamic and Python clients take, feed and resume holds; a loss is an error (SRV-118). See `wire_weaver_client`.
- Observed values are no longer lost when the link refuses an update for a moment (SRV-118). See `ww_stream`.
- The hub ends holds of a killed program at once; a person can end a holder (SRV-118). See `ww_hub`.
- `ww` shows, holds and tests levels; removing a protection is breaking (SRV-118, API-85).

## [0.22.3] - 2026-12-25

- CAN: about 1 of 64 new connections lost its first request, now none does (TR-6). See `ww_device`.

## [0.22.2] - 2026-12-25

- Split messages of some lengths are no longer lost on CAN FD (TR-34). See `ww_framer`.

## [0.22.1] - 2026-12-25

- A CAN node on an STM32 waits before it returns from bus-off, longer while the fault stays (TR-46). See `wire_weaver_can_mcan`.

## [0.22.0] - 2026-12-25

- A CAN node on an STM32 no longer loses requests while it sends or runs a handler (TR-45). See `wire_weaver_can_mcan`.

## [0.21.1] - 2026-12-25

- An owned `Vec` or `RefVec` of plain numbers is written in one copy, many times faster (shrink_wrap SW-93).
- A link with an accumulation window of zero sends at once; a call took a millisecond more (SRV-117). See `ww_device`.
- A device flooding a reliable stream with tiny events no longer fills the host's memory (CLT-133). See `wire_weaver_client`.

## [0.21.0] - 2026-12-24

- Firmware that is a node of a Chorus bus asks other nodes, one or many at once (CLT-130). See `ww_device`.
- Firmware's async client opens streams, observes properties and sends to sinks, without an allocator (CLT-127, CLT-128, CLT-129). See `ww_device`.
- A long call no longer stops the credit sinks and reliable streams of its connection (SRV-116). See `wire_weaver_server`.
- A served reliable stream keeps the reader's window; a slow reader keeps its link (SRV-115). See `wire_weaver_server`.
- The time master of a CAN bus is now its time leader, in names and docs (STD-51). See `ww_chorus`, `wire_weaver_client`.
- A device or client that floods the hub loses its own link or tunnel, nobody else's (SRV-113). See `ww_hub`.
- A device that floods its host loses the link with an error naming why (CLT-126). See `wire_weaver_client`.
- The USB API id names the device's board, `b=b135b`; hosts, hub and `ww list` show it (SRV-112). See `wire_weaver`.
- A server frees the memory of each connection that ended, not only at its shutdown (SRV-114). See `wire_weaver_server`.
- A device sends its own API crate's definitions whole; a root can leave them out (INT-31). See `wire_weaver_core`.

## [0.20.1] - 2026-12-24

- The link setup timeout covers the wait for a device to get ready (CLT-124). See `wire_weaver_client`.
- `ClientConfig::peer_timeout` sets how long a device may be silent, or turns the limit off (CLT-123). See `wire_weaver_client`.
- A connect refused over versions keeps its typed error, no longer `ConnectFailed` (CLT-122). See `wire_weaver_client`.
- `type_bundle!` embeds the bundle of one type, for a program that shows and edits its values (EVO-114). See `ww_api`.

## [0.20.0] - 2026-12-24

- A device can be reached over a serial line (TR-7). See `ww_framer`, `ww_device` and `wire_weaver_client`.
- **Breaking:** a link message tells who sent it, link generation 2; update hosts and devices together (EVO-113). See `ww_link`.
- **Breaking:** the `client = "raw"` mode, which never worked, is removed (CLT-14). See `wire_weaver_derive`.
- **Breaking:** a std client needs `borrowed` on types without a lifetime (CLT-117). See `wire_weaver_derive`.
- `client = "requests"` describes an API's requests for firmware, with their longest message (CLT-117). See `wire_weaver_derive`.
- `ww_client_core`: the host side of a link and its request table for PC and firmware, without IO (CLT-118). See `ww_client_core`.
- `client = "embedded"`: firmware calls another device, blocking, without an allocator (CLT-14). See `ww_device`, `wire_weaver_derive`.
- Two boards call each other: `client = "embedded"` is async too, also inside a server (CLT-14). See `ww_device`.
- `ww bus watch` and the hub show a node that joins right after the start (CBUS-10). See `wire_weaver_client`.
- Python reaches a program on a local socket, and a gone connection raises `Disconnected` (TOOL-27). See `wire_weaver_py`.
- **Breaking:** quantities calculate with their units in Python; `float()` takes only plain ones, write `q.number` (TOOL-46). See `wire_weaver_py`.
- An API can be read as plain data in Python with `describe()` (TOOL-47). See `wire_weaver_py`.
- Another Python extension module can hold the classes of `wire_weaver_py` over its own client (TOOL-48). See `wire_weaver_py`.
- **Breaking:** a local trait has the streams whose open returns a plain value (CLT-57). See `wire_weaver_core`.

## [0.19.1] - 2026-12-23

- An older client calls a newer device whose snapshots its host doesn't have (CLT-116). See `wire_weaver_client`.

## [0.19.0] - 2026-12-23

- **Breaking:** takes exact_units 0.2.0 and ww_base with it; saved API snapshots name the new version.
- Dropping a client on a current-thread runtime no longer blocks it for 50 ms (CLT-115). See `wire_weaver_client`.

## [0.18.0] - 2026-12-23

- A dependency's enum with a catch-all may gain a variant without a new wire line (EVO-111). See `wire_weaver_evolution`, `ww_self`.
- Urgent CAN messages pass a long one that is being sent, in both directions (TR-35). See `ww_device`, `wire_weaver_client`, `ww_link`.
- A device can serve waiting requests by priority (SRV-44). See `ww_device`.
- A host sends waiting requests by priority (CLT-52). See `wire_weaver_client`.
- A host sends a CAN node no more requests than its receive FIFO holds (TR-37). See `ww_link`, `ww_device`, `wire_weaver_client`.
- A connection to a CAN node goes through a running hub, which closes unused buses (CBUS-22). See `wire_weaver_client`, `ww_hub`.
- Several programs share a CAN bus through the hub (CBUS-22). See `ww_hub`, `ww_hub_api`, `wire_weaver_client`, `wire_weaver_cli`.
- A CAN node tells its USB serial; `ww list` shows a board on both once. See `ww_chorus_api`, `wire_weaver_cli`.
- The link tap records the frames of a CAN connection with their identifiers (TR-36). See `ww_tap`, `wire_weaver_client`.
- A SocketCAN interface follows a bit-rate switch of its CAN bus (TR-39). See `wire_weaver_client`.
- The sizes of fixed Chorus types with padding inside are exact (P2401#22dec-2059). See `ww_chorus`.
- A host sends one firmware image to many CAN nodes at once (CBUS-7). See `ww_chorus`, `ww_device`, `wire_weaver_client`.
- A CAN bus role declares its publishing period; the host flags nodes that miss it (CBUS-10). See `wire_weaver_client`.
- The boards of a CAN bus choose its time master; one takes over without a jump (STD-51). See `ww_chorus`.
- The ww hub sends its own API to programs that do not know it (SRV-109). See `ww_hub`.
- A host asks a role or group of a CAN bus and gets a result per node (CBUS-4). See `wire_weaver_client`.
- `ww_codegen!` generates the typed client of a `#[chorus_bus]` root (CBUS-4). See `wire_weaver_derive`.
- `ww bus ls`, `watch`, `call` and `assign` work on the nodes of a CAN bus (CBUS-4). See `wire_weaver_cli`.
- `ww bus budget` computes the load of a CAN bus from its bus API (CBUS-9). See `wire_weaver_client`, `wire_weaver_cli`.
- `ww bus decode` shows a CAN capture as Chorus messages by name (CBUS-8). See `ww_chorus_decode`, `wire_weaver_cli`.
- A firmware without an async runtime serves Chorus, with discovery and the bus's time (CBUS-13). See `ww_device`.
- A server with `no_alloc = false` can be a Chorus node (CBUS-14). See `wire_weaver_core`, `wire_weaver_derive`.
- An STM32 node on FDCAN can be the time master of its CAN bus (CBUS-20). See `wire_weaver_can_mcan`.
- A CAN bus keeps one time without a session: a time master and hardware timestamps (CBUS-5). See `ww_chorus`, `ww_device`, `wire_weaver_client`.
- Properties are observed by path: devices, local implementations, mounts, the hub (CLT-111). See `wire_weaver`, `wire_weaver_client`.
- Breaking: an authorization hook is asked the read of each observed property (SRV-108). See `wire_weaver_server`.
- Two views of one mount slot observe the same level side by side (CLT-111). See `wire_weaver_client`.
- Breaking: a refused write by path answers its typed error, not an `Err` (CLT-114). See `wire_weaver`, `wire_weaver_client`.

## [0.17.0] - 2026-12-22

- A server's connections hold a few KiB each at any message limit, was six times the limit (SRV-107). See `wire_weaver_server`.
- A client's connection holds 160 KB at any message limit, was twice the limit (CLT-109). See `wire_weaver_client`.
- `ww list --can` alone lists the CAN buses; a wrong name answers with them (TOOL-44). See `wire_weaver_client`, `wire_weaver_cli`.
- `im_promise` follows its default branch; programs naming it drop `branch = "next"`.
- A node id set by a person is fixed: a second board on it stays silent (CBUS-17). See `ww_chorus`.
- A bit-rate switch that a CAN node refuses strands no node (CBUS-16). See `ww_chorus`, `wire_weaver_client`.

## [0.16.0] - 2026-12-22

- `ww` closes a CAN bus also when dropped or stopped by Ctrl-C (TEST-48). See `wire_weaver_client`, `wire_weaver_cli`.
- `ww hub status` shows a CAN node's product and serial. See `ww_hub`, `wire_weaver_cli`.
- `ww list --can BUS` lists the nodes of a CAN bus, passively unless `--roll-call`. See `wire_weaver_cli`.
- `ww` commands select a CAN node with `--can BUS:NODE`. See `ww_plugin`, `wire_weaver_cli`.
- `ww sync` and other tunnels by key ask a program holding the device to hand it over. See `wire_weaver_client`.

## [0.15.0] - 2026-12-21

- Link setup logs a slow device once, by name, instead of a warning per resent hello (CLT-106). See `wire_weaver_client`.
- A client's connect loads snapshots off its runtime's threads: other tasks go on meanwhile (CLT-104). See `wire_weaver_client`.
- The hub decodes a device's API off its thread, so no device waits for it (SRV-106). See `ww_hub`.
- A lookup by signature reads each snapshot once and keeps what it finds (EVO-108). See `ww_snapshots`.
- The evolution checker never scans `CARGO_HOME` for crates it has from a path (EVO-109). See `wire_weaver_evolution`.
- `expr::to_expr` writes values as Rust expressions, quantities as `q!(120 Ω)` (CLT-103). See `ww_quantity`, `ww_self`.
- A device's error says what it means, such as arguments it could not read (SRV-105). See `ww_client_server`.
- Hosts write a quantity's whole number in the narrowest type, `u8` first (INT-30). See `ww_quantity`, `ww_self`.
- `ww` and the hub close CAN buses with an awaited `CanBus::close` that restores the interface (TR-40). See `wire_weaver_client`.
- `ww_can_sim::Driver` runs a `ww_device` server on a simulated node, for tests here and in ww_stdlib (TR-29). See `ww_can_sim`.
- Other crates register CAN interfaces that a bus name opens, such as `ww_can@500k` (TR-38). See `wire_weaver_client`.
- A bus-wide CAN bit-rate switch switches the host's interface at the same time (CBUS-15). See `wire_weaver_client`.

## [0.14.0] - 2026-12-21

- A lone CAN node no longer hangs: a frame waits 100 ms, then the link drops (TR-6). See `wire_weaver_can_mcan`.
- The CAN controller of an STM32G0 filters out frames for other nodes, as the H7's does (CBUS-3). See `wire_weaver_can_mcan`.
- Chorus discovery: heartbeats, a host roster, plug-and-play node ids, a bus-wide bit-rate change (CBUS-2). See `ww_chorus_api`, `ww_chorus`, `ww_link`, `ww_device`, `wire_weaver_client`.
- Generated std client: `new`, `config`, `attachment`, level accessors get a doc (TEST-47). See `wire_weaver_core`.
- `ww_chorus` checks its API against a snapshot on every commit (TEST-46). See `ww_chorus`.
- Wasm module images are compared exactly only on `x86_64-unknown-linux-gnu`, their build host (TEST-45). See `ww_wasm`.
- A device serves Chorus messages of a CAN bus and its link sessions alike (CBUS-3). See `ww_device`, `ww_chorus`, `ww_link`.
- Breaking: the time in a Chorus `At` is a `UnixMicros<u64>`, other bytes on the wire (EVO-106). See `ww_chorus`.
- `ww_codegen!(.., chorus = bus_api::Bus)` generates the table of a Chorus node (CBUS-3). See `wire_weaver_derive`, `ww_chorus`.

## [0.13.0] - 2026-12-21

- A client reaches one node of a CAN bus by node id (TR-6). See `ww_link`, `ww_device`, `wire_weaver_client`, `ww_hub`, `wire_weaver_can_mcan`.
- CAN FD frames of the bus link pack several messages, padded to the DLC length (TR-34). See `ww_framer`, `ww_link`, `ww_device`.
- CAN frames carry the framer head and message priority in the 29-bit ID (TR-27). See `ww_framer`, `ww_link`, `ww_device`.
- Chorus, the bus API on Data1: `ww_chorus` holds its message envelope (CBUS-1). See `ww_chorus`.
- The API model holds a Chorus bus API's groups and sync points, model format 0.15.0 (CBUS-1). See `ww_self`.
- `#[chorus_bus]` declares a bus API: roles, groups and sync points, held to append-only by the checker (CBUS-1). See `wire_weaver_derive`, `wire_weaver_evolution`.
- `ww_can_sim` simulates a CAN and CAN FD bus with its faults for tests on the paused clock (TR-29).
- Several hosts share one medium, each with its own link session; replies go to the caller (TR-28). See `ww_device`, `ww_framer`.
- Replies carry the caller's connection in a `Route`; `process_bytes` takes the call's origin (TR-28). See `wire_weaver`, `ww_device`.
- `#[staged]` properties apply at a commit; requests run at a shared time (API-66). See `ww_client_server`, `ww_device`, `wire_weaver_client`.

## [0.12.0] - 2026-12-20

- A hub link lost right after `connect()` reconnects by itself (CLT-40). See `wire_weaver_client`.
- The checker compares a generic dependency type named by a superseded signature by its kept definition (EVO-68). See `wire_weaver_evolution`.
- A snapshot's definition over a dependency refreshed in place keeps the signature it was saved with (EVO-68). See `ww_self`, `wire_weaver_evolution`.
- Project API traits take low `ww_global` ids by hand, up to 63 for hot bus frames (SRV-61).
- The host drops Data1 and Data2 messages with a warning instead of dispatching them. See `wire_weaver_client`.
- The framer reassembles per sender on shared media: keyed slots, `abort(key)`, a `PacketSource` key (TR-26). See `ww_framer`, `ww_device`.
- `--usb-path 3-1.2` finds a board on Linux bus `003`: a bus of digits compares as a number (STD-139).
- USB identity is ww_base's `ww_usb_id` in the client and firmware; serial-less boards are keyed by port (STD-139).
- Promise clients carry the caller's `CallContext`, make nested levels sub-clients, follow answered streams, `run` several calls (CLT-102).

## [0.11.0] - 2026-12-20

- Client promises run on im_promise: never polled on the UI thread, retried, woken by their answer (CLT-101). See `wire_weaver_client`.
- `ww_codegen!(.., promise_client = "Name")`: a local trait's calls as im_promise promises for immediate mode UIs (CLT-102).

## [0.10.2] - 2026-12-19

- Learned-API loads read their byte lists in one copy (SW-92). See the `shrink_wrap` changelog.
- A missing git checkout's error asks to lock a tag's commit, not the tag object (API-82).
- A connect whose medium closes at once no longer hangs (CLT-30); see `wire_weaver_client`.

## [0.10.1] - 2026-12-18

- A connect through the hub and a disconnect take about 18 ms less (CLT-100); see `wire_weaver_client`.

## [0.10.0] - 2026-12-18

- The snapshot cache keeps snapshots in binary form, read without a RON parse (EVO-105); see `ww_snapshots`.
- A repeat connect loads a learned API from the cache in about 1 ms (CLT-99); see `wire_weaver_client`.
- A client learning an API no longer scans Cargo's sources on each connect (EVO-97); see `wire_weaver_evolution`.
- A snapshot lookup that finds nothing reads Cargo's checkouts from an index in the cache (EVO-80); see `ww_snapshots`.
- A client learns a device's API from the cache in about half the time (EVO-80); see `ww_self`.
- `Verbatim<T>` keeps a hashed or signed value as the bytes it was written with (EVO-104); see `ww_api`, `wire_weaver_core`.
- One list of every device a program reaches, with its changes; `ww list` uses it (CLT-96); see `wire_weaver_client`, `wire_weaver_cli`.
- A connection's state names its route, direct or through the hub, with an event when it changes (CLT-97); see `wire_weaver_client`.
- An app moves its directly held device to the hub and keeps its client and streams (CLT-97); see `wire_weaver_client`.
- An app moves a hub-held device back into its process, unless others use it (CLT-97); see `wire_weaver_client`, `ww_hub`, `ww_hub_api`.
- A USB device moves back from the hub live, its calls in flight kept (CLT-98); see `wire_weaver_client`, `ww_hub`, `ww_hub_api`.
- A device's API declares a short product name, read through introspection, the USB API id and the hub (API-81).
- Local trait servers serve batched streams; by path they give items one by one (CLT-89); see `wire_weaver_core`, `wire_weaver_server`, `wire_weaver_client`.
- Servers with an allocator send stream items whose list or string passes 64 KiB (API-21); see `wire_weaver_core`.
- `convert_case` dependency raised 0.11 to 0.12; see `wire_weaver_core`, `wire_weaver_derive`.

## [0.9.1] - 2026-12-15

- A count with a named unit writes as text with it (`"3 sample"`), so strict units reads back what it writes (INT-28); see `ww_json`.

## [0.9.0] - 2026-12-14

- A JSON or TOML codec can require the unit with every quantity, for settings files (INT-28); see `ww_json`.
- Quantities read from text in any unit of their quantity that converts exactly, `"1 d"` into hours (INT-29); see `ww_quantity`, `ww_json`.

## [0.8.2] - 2026-12-14

- Counted and reliable streams open and resume by path, with positions, locally and from a client (CLT-88); see `wire_weaver`.

## [0.8.1] - 2026-12-14

- A settings record ending in `0xff` bytes is no longer overwritten by the next write (STD-32); see `ww_settings`.
- `shrink_wrap::ArrayVec<T, N>` in APIs: snapshots, the evolution check, servers, clients and Python (EVO-103); see `wire_weaver_core`, `ww_self`.
- `ww_tap::WIRE`: the wire version of the tap's types, so tracks of a link capture state it for `ww_tape` 0.30 (TR-14); see `ww_tap`.
- Every program built on `wire_weaver_client` reaches a device another program's hub holds, by default (CLT-39); see `wire_weaver_client`.
- A program that hosts the hub with `ww_hub` links no TLS stack and no bundled C (SRV-28, EVO-80); see `ww_hub`, `ww_snapshots`.
- Lengths and bounds take a typed const, `{ MAX_LEN.get() as usize }` of a `Bytes<u16>` (API-75); see `wire_weaver_core`.
- A lookup by signature no longer replaces a cached snapshot with another revision of its crate (EVO-80); see `ww_snapshots`.
- A definition is found when only the snapshot of its dependency is of another revision (EVO-9); see `ww_self`.
- A generated client no longer warns of another crate revision when the device has the same definition (EVO-9); see `wire_weaver_client`.

## [0.8.0] - 2026-12-13

- `ww_connect_cli`: a device's command line asks which of several devices is meant, and times each connect phase (TOOL-42); see `ww_connect_cli`.
- A generated client takes only a USB device of its API; several matches are listed once each (CLT-94); see `wire_weaver_client`.
- `EnumSet<E>` is a built-in type in APIs, JSON, Python and C (INT-27, shrink_wrap SW-91); see `ww_self`, `wire_weaver_core`.
- `char` is a built-in type in APIs, the model, JSON, Python and C (INT-26, shrink_wrap SW-90); see `ww_self`, `wire_weaver_core`.
- `ww_json`'s schema of the unit `()` is valid draft 2020-12, so a `Result<(), E>` validates (INT-15); see `ww_json`.
- `ww_json` reads and writes clock text (`3:31:15`) for a quantity of seconds (INT-25); see `ww_json`.
- `ww_json::Codec::clock()` writes every quantity of seconds as clock text, its schemas say so (INT-25); see `ww_json`.
- A host tags each server and every call carries the tag; connection ids are unique in the process (SRV-100); see `wire_weaver_server`, `wire_weaver`.
- The dynamic client, `ww`, Python, multi-request items and local traits show a typed common-error detail (CLT-93); see `wire_weaver_client`, `wire_weaver`, `ww_self`.
- The book's "Typed details" section and `just detail-budget`: a typed detail takes 96 to 144 B more flash than a text, the same stack (DOC-24); see `ww_client_server`, `wire_weaver_core`.
- `#[ww_api_root(detail = T)]`: typed handlers, clients printing the detail, checker rules (API-80); see `wire_weaver_core`, `wire_weaver_client`, `wire_weaver_evolution`.
- Common errors carry a device's typed detail beside text; protocol wire `w3.0` (SRV-98, EVO-101); see `ww_client_server`, `ww_self`, `wire_weaver_client`.
- Settings groups on w0 or without a wire version are refused by `ww api check` and at compile time (EVO-87, EVO-99); see `wire_weaver_evolution`, `ww_settings_derive`.
- A `#[track(series)]` stream may hold bools, a channel per bool, for a series of bits (API-71); see `ww_self`.
- A changed, removed or newly saved snapshot rebuilds the crates whose codegen read its directory (EVO-98); see `wire_weaver_core`, `ww_snapshots`.
- Types and unit markers that moved crates or were renamed are checked as one type with `#[moved_from]` (EVO-97); see `wire_weaver_evolution`, `ww_self`.
- Takes exact_units 0.1.1 and ww_base's prefix fix; a dynamic `Fixed` shows `90 °`, not `9000 c°` (CLT-54); see `ww_quantity`.

## [0.7.0] - 2026-12-11

- Library code names no crate only a dev-dependency reaches, so its normal build compiles (API-79); see `wire_weaver_core`.
- A default `AnyQuantity` or `Quantity<U>` reads back from its JSON to the same bytes (INT-21); see `ww_self`.
- Generated code names aliased types by their aliases where it can't reach the expansion's crates (API-45); see `wire_weaver_core`.
- Local traits take sinks as item sources, served by `serve_trait` (CLT-76); see `wire_weaver_core`, `wire_weaver_server`.
- A local trait is reached by path with bytes, `<Root>ByPath`, sinks included (CLT-90); see `wire_weaver_core`.
- Devices without introspection serve compact global ids only by default (SRV-97); see `wire_weaver_core`.
- Hosts find the bundle of a device with introspection off by API hash (INT-22); see `ww_snapshots`, `wire_weaver_client`.
- Local traits hand out mount slots as views, requests by path, gated by `Authorized` (CLT-87); see `wire_weaver`.
- Local traits take counted, reliable and batched streams, resumed by cursor and served by `serve_trait` (CLT-77); see `wire_weaver_core`, `wire_weaver_server`.
- Breaking: one dispatcher for every medium; events go out while it runs; mount slots answer `Replied` (SRV-66); see `wire_weaver`, `ww_device`, `ww_client_server`.
- Local traits observe `+observe` properties as item streams, served by `serve_trait` (CLT-58); see `wire_weaver_core`.
- `disconnect().asynch()` also waits for the connection's clock steering task to end, so a runtime dropped right after no longer panics in a worker (CLT-46).
- `ww_json::Codec::scaled` writes quantities in the largest exact prefix, `"12.345 s"` (INT-19); see `ww_json`, `ww_quantity`.
- Breaking: refusals carry the hook's reason; the hook names whom a request runs for (SRV-94, SRV-95, EVO-96); see `wire_weaver`.
- An authorization hook sees and renders a request's arguments, in process and through mounts (SRV-93); see `wire_weaver`.
- Model gaps fixed: `Result` and `AnyQuantity` defaults, consts and glob re-exports through imports, `ww_codegen!` in own tests (INT-20, INT-21, API-75..77).
- Book: a comparison page on packing messages into packets, with framing rows on each comparison page (DOC-22).
- Book: each comparison page and the at-a-glance page compare sending several items in one request (DOC-22).
- Book: comparisons of timeouts, cancel, flow control, metadata, languages and maturity; an at-a-glance page; Zenoh against Chorus (DOC-22).
- Book: each comparison page compares types, instances, keys, mounts, API identity, shared traits and errors (DOC-22).
- Book: comparison pages for Zenoh, ASN.1, CCSDS with PUS, and F Prime; multi requests beside Cap'n Proto's pipelining (DOC-22).
- Book: a Comparisons section, one page each for Binder, protobuf, gRPC, Cap'n Proto, FlatBuffers, postcard-rpc, eRPC, MAVLink and GATT (DOC-22).
- `source_bundle!()` builds on an API with a `mount!` slot, `ww_version`'s definitions in-line (EVO-93); see `wire_weaver_core`.
- `ww_device::mount::ModelModule` serves a mount slot from a model built at run time, its values in a table (SRV-92); see `ww_device`.
- Breaking: `#[track(state, dims(..))]` records a stream as a state track, each item in force until the next; model format 0.9.0 (API-74); see `ww_self`, `wire_weaver_core`.
- Macro output names crates through normal dependencies, not dev-only ones, so libraries build outside tests (EVO-91); see `wire_weaver_derive`.
- `ww_api::wire_version!()` reads a crate's declared wire version in rustc (EVO-91); see `wire_weaver_derive`.
- `source_bundle!()` also gives `SOURCE_WIRE`, the crate's declared wire version (EVO-91); see `wire_weaver_derive`.
- Breaking: a crate walk or a `Cargo.lock` read in a build script stays in the script's own package and names the macro to use instead; `ww_snapshots::build::workspace_set` is gone (API-14); see `wire_weaver_core`, `ww_snapshots`.
- `snapshot_set!()` embeds the snapshots of the build's lock in rustc (EVO-90); see `wire_weaver_derive`, `ww_snapshots`.
- `source_bundle!()` embeds a crate's bundle made from its source in rustc, other crates' definitions in-line (EVO-89); see `wire_weaver_derive`, `wire_weaver_core`.
- A named pipe's client on Windows is known by its account (`Sid`, `Peer::Windows`), and the pipe is locked to its owner's account (SRV-71); see `wire_weaver`, `ww_local_socket`, `wire_weaver_server`.
- The checker compares a dependency without a wire line by its definitions, not its crate version (EVO-88); see `wire_weaver_evolution`.
- The checker compares settings groups slot by slot with their snapshot; model format 0.8.0 (EVO-87); see `wire_weaver_evolution`, `ww_self`.
- Breaking: the client fetches API snapshots only with `snapshot_fetch` (EVO-80); see `wire_weaver_client`.
- Breaking: boot ROM flashing moved from `wire_weaver_client::follow` to ww_stdlib's `ww_boot_rom`; the client links no flasher (CLT-21); see `wire_weaver_client`.
- Book: the ww_stdlib crate pages and the derive reference include compiled code (DOC-17); see their changelogs.
- Book Advanced: the hub pages mark their glossary terms and split long sentences (DOC-17); see `docs/advanced/hub_*.md`.
- Book Introduction and Basic: glossary terms marked, sentences shortened, each page hands over to the next (DOC-17).

- Book: "Calls and stored values" in `docs/evolution/versions.md` explains why w0 breaks are free only for calls (EVO-41).
- `ww api scaffold`'s w0 note: breaks are free for calls, not for stored values (EVO-41); see `wire_weaver_core`.
- `own_snapshot!()` embeds a types crate's own saved snapshot as bundle bytes and API hash (EVO-86); see `wire_weaver_derive`.
- Breaking: `ww api save` keeps a preliminary snapshot on w0, and a stale one fails the check (EVO-41); see `wire_weaver_evolution`.
- Fix: `cargo run` in `examples_mcu/ecc_flash_g0b1` no longer asks for `--bin`: the package names its default binary.
- Book Reference: the standard library list has pages for `ww_counters`, `ww_dfu` and `ww_recorder` (DOC-17); see ww_stdlib.
- Book Articles: `Series` is an essay again; its measurements moved to the Nomicon's series page (DOC-17); see `docs/articles/series.md`.
- Book Reference: a writing style section for writers, and the conformance matrix explains its marks in a table (DOC-17).
- Book Reference: the examples pages are written from `docs/examples/catalogue.toml` with the chapters using each, and checked (DOC-17); see `tests/book_examples`.
- Book Reference: the command line reference is a page per command group, with help text written by a golden test (DOC-17); see `wire_weaver_cli`.
- Book Reference: the five feature trackers are one page of links, no longer copied into the book (DOC-17); see `ww_book`.
- Book Nomicon: Inside shrink_wrap and code size split into eight pages (wire format internals and encodings,
  conformance, the code size bench, where the bytes went, hot paths and build settings, what is left) plus a new
  page on `Series`' CPU and flash story, with two generated figures (DOC-17); see `docs/nomicon/series_bits_and_cycles.md`.
- Book Nomicon: how the code is laid out, requests and events with tested bytes, and the API model are small pages (`docs/nomicon/`, `tests/dispatch_golden`, `examples/thermometer`).
- Book Nomicon: 3.17 where stream data gets lost and stream stores, 3.18 the framer on the wire with tested bits; see `docs/nomicon/`, `examples/link_tour`, `examples/capture`.
- Book Nomicon: addressing, trait attachments, the stream protocol and credit sinks are small pages with tested bytes and a stream figure (`docs/nomicon/`, `tests/book_protocol`).
- Book Nomicon: Inside the checker is four pages with a tested padding example (`docs/nomicon/checker_*.md`, `tests/checker_padding`); Inside ww_dfu is three pages in ww_stdlib.
- Fix: decoding a `Series` takes 464.2 instructions per item at `fw-z`, was 660.8 since SW-87, via shrink_wrap's `SeriesColumns::open`; see `docs/articles/units_budget.md`.
- Fix: struct encode in the units budget takes 185.8 instructions at `fw-z`, not 264.8: shrink_wrap writes wide numbers without `memcpy`.
- Book Advanced: Types in depth is split into small pages with tested code: types in an API, special types, layouts, series, showcase, use cases and C (`docs/advanced/`, `shrink_wrap_c/tests/book.rs`); `docs/types.md` is gone.
- Fix: `ww-book assemble` runs at the same time wait for each other on a shared book checkout; see `ww_book`.
- Book chapters 2.20 to 2.23 and 2.26: observing at rate, every sample, batching and running totals (DOC-17); see `docs/advanced/`.
- Book chapter 2.25 Streams that lose nothing: five pages on the capture example, Rust examples and a positions figure; see `docs/advanced/`.
- Book chapters 2.27, 2.28: settings store and ECC-safe flash in seven pages; Nucleo G0B1RE settings firmware uses `EccSafeFlash`.
- Book chapter 2.24 Stream compression on the new `console` example, a shell whose output streams LZ4-compressed (API-55); see `docs/advanced/`.
- Book chapter 2.9, arguments that evolve; bench supply gains `set_limits` and `reset` (DOC-17, EX-19); see `examples/bench_supply`.
- Book chapter 2.10, constants; bench supply reports its serial number and channel ratings (DOC-17, EX-19).
- Book chapter 2.11, keyed arrays, with the new `dissector_api` and `dissector` examples; `ww call` takes keys in paths (DOC-17, CLT-72).
- Book chapters 2.12 to 2.19: optional items, handlers, large messages, several requests, claims, tracks, dynamic client, JSON and errors (DOC-17).
- Bench supply gains `#[claim(exclusive)]` on its channels, `multi_req = true`, and the examples `bench_supply_multi`, `bench_supply_dump` and `bench_supply_json` (EX-19).
- Book chapters What a server costs in flash and What `Fixed` costs, rerun and recorded by `just book-budgets` (DOC-17); see `docs/nomicon`.
- DWT cycles of the dispatcher and of `Fixed` measured on an STM32H725 (`just book-cycles`); `fw_budget` gains `--probe` and `--no-qemu` (TEST-27, TEST-30); see `docs/nomicon`.
- Book figures of the transport chapters, Your own project, Folder structure and For writers redrawn with the figure classes (DOC-17).
- Book Introduction and home page after review: transports by kind, servers with many clients, exact struct length costs, ShrinkWrap against ASN.1 UPER evolution; the size bench's rows are named ShrinkWrap (plain) and (tuned).
- Fix: a local trait with `ww_si` types compiles in its own API crate (CLT-57); see `wire_weaver_core`.
- Example `door_lock` replaces `local_trait`: a door lock with typed numbers and doors by name, local and remote through one call site (CLT-57, CLT-58, SRV-49); see `examples/door_lock`.
- Example `job_queue`: a print queue served on the PC to many programs at once, with who asked, observing, streams, holds and an authorization hook (SRV-49); see `examples/job_queue`.
- Book chapter 2.29 and 2.30: the same API in process and a service on the PC, in twelve pages replacing "Local trait" and "Host server"; see `docs/advanced/`.
- Book chapters Mounts and Wasm modules on the media box and the wasm slot firmware, with a figure; they replace `api/mounts.md` (DOC-17); see `docs/advanced`.
- Example media box: a TV box's API with mount slots served by a home hub in another process (DOC-17); see `examples/media_box`.
- Book part Evolution in depth rewritten on the temperature logger, with rules, checker and every-commit checks on pages of their own (DOC-17).
- Motor controller demo in `examples/`: its own motor model, book numbers written by tests (EX-26).
- Book chapter Firmware update, with the update chapters after it: nav titles and glossary terms (DOC-17).
- Book chapters on the device recorder, counters, device time and the rest of the standard library: nav titles and glossary terms (DOC-17).
- Book Advanced units in depth 2.33 to 2.38: 31 pages on compiled examples, source pages include book files with `@book/` (DOC-20); see `ww_book`.
- `ww api scaffold` writes unit types through `ww_si`, which a server depends on, not `exact_units` (TOOL-3); see `wire_weaver_core`.
- Unit-suffix hints of `ww api check` and `ww api scaffold` suggest `ww_si` types (TOOL-22); see `wire_weaver_core`.
- Book figures follow the page's light and dark scheme; the call path and the four generated figures are redrawn (DOC-21).
- Book figures of the Introduction and Basic parts are redrawn in the kit's style, inlined next to the text that needs them, without waivers (DOC-21).
- Book figures of the sensor, instrument and API-change chapters are redrawn in the page's scheme, each with a caption (DOC-21).
- The book's frame is checked by the kit's `vz check`, figures included; `ww-book check` is gone (DOC-21); see `ww_book`.
- Nucleo G0B1RE bins keep a crash record across a reset and log the reset cause at boot; `settings` resets on a fault instead of spinning (EX-27); see `examples_mcu/nucleo_g0b1re`.
- Book Advanced transport chapters: USB inside, the link layer, link sessions, the framer, following a reboot and capturing traffic, on the new `link_tour` example and a thermometer tap test (DOC-17); they replace `transport/usb_internals.md`, `ww_link.md`, `ww_framer.md`, `follow_reboot.md` and `tap.md`.
- `ww api scaffold` writes unit types through `ww_si`, which a server depends on, not `exact_units` (TOOL-3); see `wire_weaver_core`.
- Unit-suffix hints of `ww api check` and `ww api scaffold` suggest `ww_si` types (TOOL-22); see `wire_weaver_core`.
- Book chapters 2.54 to 2.61: the hub page split into eight Advanced pages, from sharing a device to captures; see `docs/advanced/hub_*.md`.
- Book example A10, the shared bench: a test fixture shared by a sweep, a viewer and a Python monitor through the ww hub; see `examples/shared_bench`.
- Python and the dynamic client resume a reliable stream whose function returns a `Result` (API-31); see `wire_weaver_client`.
- Book chapters on Python streams that lose nothing, observing every sample and working without a device (DOC-17).
- Example `capture_api` and `capture`: a simulated logic analyzer with reliable and counted streams and batched observing (DOC-17).
- Book chapter Choosing a device: filters, `ww.toml`, probes, WebSocket; `cli.md` folds into the command reference (DOC-17).
- Book page "On a Pico 2" with the Pico 2's blinky firmware run once on a board; the firmware sets a product name and label (DOC-17); see `examples_mcu/rp2`.
- Blinky after a change: `blinky_api` 0.1.1 beside 0.1.0, old and new hosts and firmware in one test (DOC-17); see `examples/blinky_evolved`.
- Book chapter Changing your API on blinky: old and new hosts and firmware, the checker's verdict, a figure (DOC-17); replaces `evolution/overview.md`.
- Book chapter Your own project: the thermometer's crates, templates, handlers from `ww api scaffold` (DOC-17).
- `thermometer_sim --still`: the simulated room keeps 21.50 °C, so scripts print the same temperatures every run (DOC-17).
- Book chapter Python in full: looking around, values, units, streams, sinks and errors on the thermometer (DOC-17).
- Book Introduction 0.1 to 0.5 with a generated wire-size chart; it replaces the generated features page (DOC-17, DOC-9); see `docs/intro`.
- Book chapters 1.16 to 1.19, an instrument: errors, effects and labels, a pytest bench, settings in flash (DOC-17).
- Settings example: `meter_window` is a bounded `Fixed` time, and `settings_reboot` shows a reboot (EX-15); see `examples/settings`.
- Bench supply example: limits refuse a change while the output is on, `set_output` actuates, labelled channels, an errors program (EX-19).
- Book chapters 1.5 to 1.9: a first device on the PC, its methods, a Nucleo G0B1RE, `ww` and Python (DOC-17); see `examples/blinky`.
- Blinky example: `set_led` and `blinks` methods, one server in `blinky_device` for the simulated device and every board (EX-25); see `examples/blinky`.
- `ww call` calls a method or reads and writes a property on any device, from introspection alone (TOOL-41); see `wire_weaver_cli`.
- Book: `ww` transcripts are coloured by a `ww` fence, and files named in chapter 1.12 open cards (DOC-18); see `docs_ext`.
- Wire sizes compared: eight messages on nine formats, WireWeaver plain and tuned, in the book (EX-20); see `examples/compare_wire_formats`.
- Book chapters 1.1 to 1.4, "Your data on the wire", on the sensor packet; `types.md` becomes "Types in depth" (DOC-17).
- Sensor packet example: a struct on a radio link with shrink_wrap alone, its next firmware read by old gateways (EX-21); see `examples/sensor_packet`.
- Book chapters 1.10, 1.11 and 1.13 to 1.15 on the thermometer: units, points, observing, streams, channels (DOC-17); see `examples/thermometer`.
- Thermometer example programs for units, observing, streams and channels, with their Python scripts (EX-18); see `examples/thermometer`, `examples/thermometer_py`.
- Book chapters Getting connected, 1.20 to 1.26; the transport pages become Advanced (DOC-17); see `examples/thermometer`.
- `udp::TokioReadiness::new` serves a UDP socket on tokio without a host server (DOC-17); see `wire_weaver_server`.
- Copied book pages bring their figures: `ww-book assemble` copies a source's `docs/assets/` beside its pages (DOC-17); see `ww_book`.
- Golden book outputs of a test go into its own repository, so ww_stdlib keeps its own `docs/generated/` (DOC-16); see `book_outputs`.
- Book chapter Properties on the thermometer: includes, a `ww` transcript, a Python script, a figure (DOC-17); see `examples/thermometer_py`.
- `ww --websocket URL` and Python `connect(websocket_url=..)` reach a WebSocket device, such as a simulated one (CLT-85); see `ww_plugin`, `wire_weaver_py`.
- Bench supply example: two channels with voltage and current limits, an output switch that refuses instead of overloading the simulated load, and a pytest bench through the ww hub (EX-19); see `examples/bench_supply_api`, `examples/bench_supply`, `examples/bench_supply_py`.
- The book reads in level order: Introduction, Basic, Advanced, Nomicon, then Reference and Articles, checked by `ww-book check`, with a glossary, abbreviations and generated outputs (DOC-16); see `ww_book`, `book_outputs`.
- Thermometer example: `thermometer_api` is the bench's line 1 at w1.0, kept equal by a test (EX-18); see `examples/thermometer_api`.
- Wasm modules in a mount slot: a firmware loads an API compiled to wasm on wasefire-interpreter or wasmi, tested on B135B (SRV-85); see `ww_wasm`.
- Global trait paths reach a firmware's in-process modules, no heap (SRV-82); see `ww_device`, `wire_weaver`, `ww_self`, `ww_client_server`, `wire_weaver_core`.
- Async `no_alloc` servers observe getters borrowing from the server, like two mount presences (SRV-83); see `wire_weaver_core`, `ww_stream`.
- The docs site moves onto the `vhrd_zensical` book kit (DOC-13): one kit pin, `vz build`/`vz serve`, a footer build stamp, the `vz-console`/`vz-rust` lexers, and code-link cards for the main crates; code links on copied ww_stdlib, ww_base and shrink_wrap pages resolve against their repositories (`target/vz/sources.toml`, written by `ww_book`).
- Mount slots served in process: a firmware serves a slot from a wasm or linked module, checked, no heap (SRV-81); see `ww_device`, `ww_self`, `ww_client_server`, `wire_weaver_core`.
- Decoding an `Event` on an MCU takes 520 B of stack, was 6.6 KB, via shrink_wrap SW-87; see `ww_client_server`.
- Mount prefix rewrite without a heap: firmware forwards through a fixed-capacity path, same bytes as hosts (SRV-80); see `ww_client_server`.
- Mounted calls: the front's policy sees their effects, the backend which client called (SRV-79, EVO-85); see `ww_client_server`, `wire_weaver`, `wire_weaver_server`.
- Mount forwarder: mount slots reach backend processes over a socket, on tokio or calloop (SRV-78); see `ww_byte_stream`, `ww_client_server`, `wire_weaver_server`, `ww_calloop`.
- Mount forwarding: requests and events crossing a mount slot are rewritten in the envelope, global paths reach mounted APIs (SRV-77); see `ww_client_server`, `wire_weaver_server`.
- Mount views: clients reach a mounted API with its own facts, relearned per mount and resumed after link gaps (CLT-84); see `wire_weaver_client`, `wire_weaver_core`, `wire_weaver_cli`.
- Mount slots: `mount!` and `mounts!` declare levels whose API is known only at run time (SRV-76); see `ww_api`, `ww_self`, `ww_client_server`, `wire_weaver_core`, `wire_weaver_client`.
- An API crate carries its own model as bytes, `ww_codegen!(crate :: Root, bundle = ..)`, for `ww_json` in installed programs (API-73); see `wire_weaver_derive`, `wire_weaver_core`.
- Clients find WebSocket servers on the LAN over DNS-SD and follow one to its new address (CLT-82); see `ww_dns_sd`, `wire_weaver_client`.
- `keyed!` takes a key that borrows, a string name, owned wherever a key is kept (API-72); see `wire_weaver_derive`, `wire_weaver_core`.
- New crate `ww_json`: the values of any API as JSON and back, quantities as text with their unit, errors with JSON paths (INT-14), and a JSON Schema of every argument list, result, property and stream item (INT-15); see `ww_json`, `wire_weaver_client`.
- `#[track(points | spans | series, dims(..), flags)]` on streams says how recorders lay them out; model format 0.6.0 (`ww_self`, `wire_weaver_core`, `wire_weaver_evolution`, `ww_snapshots`, `ww_tap`; API-71).
- The client and server build for Android: USB is only where a crate asks for it (`wire_weaver_client`, `wire_weaver_server`).
- `ww_json` reads and writes TOML by the JSON form's rules: settings levels decoded onto a base value, changes written back keeping comments (INT-18); see `ww_json`.
- New crate `ww_quantity`: the dynamic quantities of `wire_weaver_client::quantity`, so `ww_json` builds without the client runtime (CLT-31); see `ww_quantity`, `wire_weaver_client`, `ww_json`.

## [0.6.0] - 2026-11-22

- One authorization hook guards a host server and in-process calls (`Authorized`), and may hold a call for a person's approval (SRV-72); see `wire_weaver`, `wire_weaver_server`, `wire_weaver_core`, `ww_client_server`.
- The README has a new description and one crates.io badge; the crate table and the badges of every published crate moved to `CRATES.md`, and the book's Architecture page groups the crates and sibling repositories by layer.
- The thermo bench's history is an API's cycle: w0, lines 1 to 3 from 1.0.0, line 1 retired in 4.0.0 (EVO-42); see `tests/thermo_api`.
- The local trait and `serve_trait` cover nested levels and resource arrays (CLT-58); see `wire_weaver_core`, `wire_weaver_derive`, `wire_weaver`, `wire_weaver_server`.
- API items declare their effects (`#[effect(..)]`, required), carried in introspection, read by the hub and `ww info --effects` (API-58); see `ww_self`, `wire_weaver_core`, `ww_hub`, `wire_weaver_cli`.
- The tap decoder, `ww_tape_bundle` and the tape identity tests moved to ww_tools; nothing here depends on `ww_tape` (TR-14); see `wire_weaver_client`, `ww_tap`.
- `ww monitor`, `ww stats`, `ww capture`, `ww explain FILE` and ww_tap's `Recorder` are removed; the tap hook stays (TOOL-14, TR-14); see `ww_tap`, `wire_weaver_cli`, `wire_weaver_client`.
- A reconnect onto another revision of the device's API learns it again and resumes what still holds (CLT-81); see `wire_weaver_client`.
- A connect races a device's addresses and takes the first to open (CLT-80); see `wire_weaver_client`.
- `retry_now()` hurries a keep-trying connection: next attempt now, a restart, or a ping (CLT-75); see `wire_weaver_client`.
- A connect attempt stops half way without losing its command channel (CLT-75); see `wire_weaver_client`.
- Host server listeners stop alone, and one client's error no longer ends a listener (SRV-75); see `ww_calloop`, `wire_weaver_server`, `ww_device`.
- A host server's backend gets an `end` step when its connection ends (SRV-74); see `wire_weaver_server`.
- The tap records a device's identity as track dimensions: two devices of one API share keys, differ in ids (TR-14); see `ww_tap`, `wire_weaver_client`.
- The local trait without `Send`, for single-threaded services, served by `serve_trait` (SRV-73); see `wire_weaver_derive`, `wire_weaver_server`.
- A `serve_trait` stream that ends closes the client's stream; see `wire_weaver_core`.
- The ww hub serves its API on the host server; shutdown futures carry the clients' disconnect reason (SRV-67); see `ww_hub`, `wire_weaver_server`.

- A server generated with `serve_trait` forwards every request to the API's local trait (SRV-49); see `wire_weaver_derive`, `wire_weaver_server`.
- New crate `ww_calloop`: the host server on a calloop event loop (SRV-70); see `ww_calloop` and `wire_weaver_server`.
- Host services choose who may connect (same user, a group, everyone) and authorize each request with a hook (SRV-46); see `ww_local_socket` and `wire_weaver_server`.
- Requests carry an optional context (trace, deadline), a cancel request and four new error kinds on the wire (EVO-84, SRV-47); see `ww_client_server`.
- Host server drops a request at its deadline or the client's cancel, and clients send both (SRV-47); see `wire_weaver_server` and `wire_weaver_client`.
- New crate `ww_trace_context`: the W3C trace types, with an API snapshot (SRV-47).
- Running totals over a plain sink (API-70): `Totals<T>`; see `ww_api`, `ww_stream`, `wire_weaver_client`, `wire_weaver_core`.
- `ww_codegen!`'s model strings parse without pest and reject what they used to ignore; see `wire_weaver_core`.
- ww_tape's definitions number tracks and clocks, and its keys and ids have types (READ-5); see `ww_tap`, `wire_weaver_client`, `ww_tape_bundle`.
- UDP serves several hosts on one port, a link each (SRV-68); see `ww_device`.
- Host server on UDP: a connection per host (SRV-69); see `wire_weaver_server`, `ww_device` and `ww_framer`.
- Docs name the Portwright repo `portwright` (was `typec_dongle`, renamed).
- `just lint` and CI run spirit_level (`spirit_level.toml`); every crate declares `rust-version = "1.99"`.
- New crate `wire_weaver_server` (SRV-12): many clients on one API, on any async runtime; see its changelog and `wire_weaver_client`.
- `ErrorKind::Overloaded` appended to the wire (EVO-83): a host server's cap across connections answers with it; see `ww_client_server` and `wire_weaver_server`.
- Host server: shared calls side by side, the origin in every handler, stream pumps (SRV-12); see `wire_weaver_server`, `wire_weaver` and `wire_weaver_core`.
- Host server on a local socket, also under systemd socket activation (SRV-12); see `wire_weaver_server`, `ww_local_socket` and `wire_weaver_client`.
- New crate `ww_byte_stream` (TR-19): the connection preamble and message framing, moved from `ww_local_socket`.
- Byte-stream transport (TR-19): TCP, stdio, own streams and WebSocket framing; several APIs per listener.
- Comments, `#[allow]` reasons and `todo!()` cleaned up for spirit_level; see `wire_weaver_client` and `wire_weaver_core` changelogs.
- Tapes and logring have books of their own: the book keeps a short page on each, linking there (DOC-12).
- The book's copied trackers link their repository's other files on the web at the locked commit; see `ww_book`.
- ww_tape moves to 0081196: a track's items say what they are (FMT-12), so older tap files don't read; see `ww_tap`.
- `ww tap` creates a capture under its own name, no `FILE.partial`; ww_tape 84a845f locks the open file itself (FS-1).
- ww_tape moves to 880b4f7: a piece closes more than once (WRITE-7); the Features page names ww_tape items by their new ids; see `wire_weaver_cli`.
- ww_tape moves to b3b6172: its file layer is `ww_tape_fs`; see `wire_weaver_client` and `wire_weaver_cli`.
- ww_tape moves to 2bfdd07 (track owner, relations, keyed stores, lock files); see `ww_tap` and `wire_weaver_cli`.
- `just test-all` runs `cargo test --workspace --doc` as CI does (nextest never ran doctests, so a broken one stayed hidden); see the `ww_api` changelog for the one this caught.
- A failed `save` no longer risks deleting a file put at its path since, on a filesystem that reuses a freed inode number right away; see `ww_hub`.
- The hub serves a client that connected before its idle check; its idle and keep tests no longer race the client's first connect; see `ww_hub`.
- New crate `ww_plugin` (TOOL-40): device arguments and plugin protocol without `ww_hub`, moved out of `wire_weaver_cli`, which re-exports them; see the `ww_plugin` and `wire_weaver_cli` changelogs.
- `tests_common::resolver()` resolves over the workspace of the test that runs, not tests_common's own: a workspace taking tests_common by git finds its own API crates' snapshots.
- The crate walker in a crate built as a dependency follows the building workspace's Cargo.lock, not the crate's own; see `ww_snapshots`.
- The features page no longer needs an entries.md edit when shrink_wrap, ww_base, ww_tape or ww_stdlib lands a feature (TEST-39).
- **Breaking:** ww_tape, ww_tape_benchmarks, ww_tape_fuzz, the tape fuzz targets and golden files moved to vhrdtech/ww_tape; take ww_tape by git there.
- The book assembles ww_tape's pages and feature tracker into the Tapes chapter, with its format reference; the link tap page keeps the tap's parts.
- The lock takes `ww_tape` cc9160c, format version 1: definitions and state put near their use (STD-135); see the `ww_tap`, `wire_weaver_client` and `wire_weaver_cli` changelogs.
- **Breaking:** ww_si, ww_numeric, ww_version, ww_global, ww_error, ww_date_time, ww_keyed and ww_crc moved to vhrdtech/ww_base; take them by git there.
- The book assembles ww_base's pages and feature tracker into the standard library section; `tests/stdlib_evolution` checks ww_base's snapshots from its locked checkout.
- **Breaking:** shrink_wrap, shrink_wrap_derive, the size bench, fuzz targets and SerDes pages moved to romixlab/shrink_wrap; take them by git there.
- The C runtime is `shrink_wrap_c/`; a generated server's reply size is `just size-bench-reply` (TEST-17).
- The book assembles shrink_wrap's pages and feature tracker from its locked checkout (`ww_book`, `just book-assemble`).
- The crate walker reads a `[patch]` from a `.cargo/config.toml` above the workspace, as Cargo does.
- `name_path` and `key_in_bundle` move from `ww_tape`'s `bundle` feature to the new `ww_tape_bundle` crate (R11): the tape format no longer depends on `ww_self`. See the `ww_tape` and `ww_tape_bundle` changelogs.
- `WIRE_WEAVER_HOME` moves the host's `~/.wire_weaver` (EVO-80); the workspace's tests run on a scratch one with `WW_OFFLINE=1` (a nextest setup script). See the `ww_self`, `ww_snapshots` and `wire_weaver_core` changelogs.
- Tests read no host state (EVO-80): each test device seeds a scratch cache with its introspection data (`WW_SELF_BYTES`, `cache_introspection`), clients connect through an offline resolver. See the `wire_weaver_core`, `wire_weaver_client` and `wire_weaver_cli` changelogs.
- A client connection resolves snapshots through the resolver it is given (EVO-80): `ClientConfig::resolver`, `HubConfig::resolver`, `Resolver::offline` for tests. See the `ww_snapshots`, `wire_weaver_client` and `ww_hub` changelogs.
- Common errors leave the API error enums (STD-16, SRV-63): `#[common]` and `HasCommon` are gone, a handler returns `Result<T, wire_weaver::Error<'_, E>>` or `Result<T, CommonError>`, the protocol carries the common error as its error event, clients get `CallError::Common`, tools read it without matching a crate; 20 `ww_stdlib` API crates and `ww_timebase` move to a new wire line, `ww_counters`, `ww_log`, `ww_timebase` and `ww_uart` lose their error enums. See the `ww_error`, `ww_api`, `shrink_wrap`, `wire_weaver`, `ww_client_server`, `wire_weaver_core`, `wire_weaver_client`, `ww_self`, `wire_weaver_cli`, `wire_weaver_py`, `ww_pin_probe`, `ww_bus_slave`, `ww_timebase` and `ww_stdlib/*` changelogs.
- Common errors in the protocol, part 1 (STD-16): `ww_client_server::ErrorKind::Common` (`w2.0`, generation 2), `ww_api::Error<E>` with `api_error!`, `wire_weaver::IntoOutput`, `CallError::Common` on both call error types, the hub refuses a claimed resource with a plain `InUse`, Python raises `RemoteError` for it. See the `ww_client_server`, `ww_error`, `ww_api`, `wire_weaver`, `wire_weaver_client`, `ww_hub`, `wire_weaver_py`, `ww_i2c_hl`, `ww_gpio_hl`, `ww_std_cli` and `ww_report` changelogs.
- `ww` commands register themselves (TOOL-36): `wire_weaver_cli` and the new `ww_std_cli` are libraries, the binary is the crate `ww` (`ww_tools/ww`); `wire_weaver_py` is a library and the wheel the crate `wire_weaver_wheel` (CLT-74). See the `wire_weaver_cli`, `ww_std_cli`, `ww`, `wire_weaver_py` and `wire_weaver_wheel` changelogs.
- `ww_api`, the API crate prelude (API-68): an API crate depends on `ww_api` instead of `wire_weaver`; `wire_weaver` re-exports it and drops `ww_error` and `api_doc`; the deprecated `ww_api!` macro is gone. See the `ww_api`, `wire_weaver`, `wire_weaver_derive`, `wire_weaver_core`, `shrink_wrap` and `ww_stdlib/*` changelogs.
- `ww_tape` finished pieces end on 4 KiB (STD-134): pieces clone back to back into one file. See the `ww_tape` changelog.
- Conformance matrix: the borrowed writer is a consumer of every case, and generated shape cases cover every list and string field kind (TEST-37).
- Multi requests with an empty argument list lose a padding byte (EVO-81, SW-81): both forms read the same on every reader. See the `shrink_wrap` and `ww_client_server` changelogs.
- `ww_tape` ALP sample codec (STD-130): lossless floats that began as decimals stored as bit-packed integers. See the `ww_tape` changelog.
- `ww_tape` v2 summary blocks (STD-121): a stored event item tree and mergeable series summaries. See the `ww_tape` changelog.
- `ww_tape` format v2 describe (STD-117): clocks with exact rates, clock maps, typed describe items, track dimensions, i64 ticks per clock, canonical describe order. See the `ww_tape`, `ww_tap` and `wire_weaver_client` changelogs.
- exact_units taken up to 424b8df (NUM-46 `Ratio64`, NUM-47, NUM-48, NUM-43, IO-17, IO-18): `ww_tape` clock map slopes are `Ratio64`s. See the `ww_tape` changelog.
- Priority in 3 bits plus a reserved bit (EVO-76): `wire_weaver::Priority` has 8 levels as CAN and Cyphal carry, `NORMAL` 2, urgent from 4; `ww_client_server::Request` carries `priority: U3` and `reserved: bool` in the 4 bits the nibble took, so a default request keeps its bytes. Wire break, nothing in use. See the `wire_weaver`, `ww_client_server`, `wire_weaver_client`, `wire_weaver_core` and `ww_device` changelogs.
- The book's Evolution chapter is rewritten as a story at three levels: a short Basic page (`evolution/overview.md`), then versions and wire lines (new `versions.md`), what can change (`rules.md`), the checker, units, several lines and the crate layers with the generations from the wire line (EVO-71), and a Nomicon page on padding bits, shape and docs signatures, superseded definitions and old snapshots (new `inside_the_checker.md`). Links into the moved sections follow, also in the checker's messages (see the `wire_weaver_evolution`, `wire_weaver_cli` and `wire_weaver_core` changelogs).
- A definition has a shape signature without docs, its identity, and a signature with docs (EVO-69): devices, hosts, snapshots and the evolution checker match definitions by shape, so a dependency's doc fix is a `note:` or "documentation updated", never another API; frozen snapshots are read as saved (`tests/thermo_api`, older `ww_si`/`ww_adc` back to their saved bytes, with `ww api keep-superseded`), and the conformance corpus seals signatures. Wire: skipped references and API hashes change once. See the `ww_self`, `wire_weaver_core`, `wire_weaver_evolution`, `wire_weaver_client`, `wire_weaver_snapshots` and `wire_weaver_cli` changelogs.
- The walker reads every exact_units codec shape (`Table`, `Offset`, `MantissaExponent`), so whole-crate walks of exact_units work again (taken up at 58cc839, whose `CanFdDlc` and HRD tables are written out); a generic codec (`Transfer<Q, C>`) is refused where an API uses it until STD-112. The evolution checker fails loudly, naming the type, when one side lacks a generic definition, instead of giving a wrong bound verdict. See the `wire_weaver_core` and `wire_weaver_evolution` changelogs.
- exact_units taken up to c132f58 (UNIT-19 bit/s and B/s rates, UNIT-6 counted markers, NUM-32 the atomic mass constant, a codec's `codes`/`nominal`/`curve`, wire change EVO-55): the walker reads the new `CodecDef` shape and the `m_u` magnitude symbol, and a hardcoded stand-in for `exact_units::Fraction` (a macro-generated struct) so `CodecDef::curve` resolves; `shrink_wrap`'s C requantizer gains `Rounding::NearestCeil`. See the `ww_self`, `wire_weaver_core`, `ww_si`, `wire_weaver_py` and `shrink_wrap/c` changelogs.
- `ww api check` runs on `ww_client_server`: the walker skips `shrink_wrap`'s nightly gate and reads `UVlq32Backfill` as a `UVlq32` (see the `wire_weaver_core` changelog).
- The multi-line bench on one API crate (EVO-42): `tests/thermo_api` 4.0.0 holds wire lines 1 to 3 as roots (`wire_v1`, `wire_v2`, `wire_v3`) with what they share in `common`, back in the workspace; the driver `tests/thermo` uses the enum facade and one shared `ww_indication` client. Found on the way: a sub-level trait named through a `use` (`wire_weaver_core`) and two roots' same-named traits taken as one shared trait (`wire_weaver_evolution`). See those changelogs.
- The walker parses a dependency's module files only when something looks into them, so a `#[ww_trait]` walk of `ww_pwm` takes about half the time (see the `wire_weaver_core` changelog).
- `ww api line new` / `retire` start and end a wire line of a multi-root API crate (TOOL-33, see `wire_weaver_cli/CHANGELOG.md`).
- `ww_si::Timed.t` is a device time point, `Timed<V, Tm = DeviceMicros<u32>>`, unwrapped on the host by `TimeUnwrapper` (STD-110, wire change EVO-51, `ww_si` 0.5.0 on wire `w5.0`); a batched stream picks its time point with `batched(time = ..)` (API-61), typed stream handles carry the time type (CLT-70). See the `ww_si`, `ww_stream`, `wire_weaver_core`, `wire_weaver_client`, `ww_self` and `wire_weaver_py` changelogs.
- What a ww_si prefix carried per item costs in a `Series`, measured on the motor demo's FOC level against the same numbers as `Fixed` (Cortex-M3 under QEMU, STM32H725): about 2 % more bytes, 19-57 % more cycles from the store, 2-3.5x by the item walk, and a column whose prefix changes mid-batch is walked (SW-77, SW-78). A round trip and the conformance case `stdlib.si.timed.series.prefix_change` cover a prefix that changes mid-batch. See `docs/serdes/series.md#a-prefix-per-item`.
- `ww_si` re-exports the binary angles and the rest of exact_units' fixed-point aliases; `ww_logic_analyzer` and `ww_signal_generator` build without default features; AGENTS.md and the `ww_numeric` page say what exists today (see those changelogs).
- Every `ww_stdlib` crate, `ww_client_server` included, checked against its own `api_snapshots/` from `cargo test`, not only by `ww api check` run by hand (TOOL-31), through a new `tests/stdlib_evolution` crate, one `#[test]` per stdlib crate, rather than a `tests/evolution.rs` and the `wire_weaver_evolution` dev-dependency on each crate itself: that dev-dependency turned on wide number features in shared deps (`ww_numeric`, `exact_units`) through cargo's feature unification, breaking `ww_si`'s and `ww_numeric`'s narrow-feature-set firmware-budget tests (`cargo test -p ww_si --no-default-features --features time,electrical,u32,i32,f32 --test store`, `Store` 768 B instead of 352). `ww_client_server`'s own first snapshot stays out of `wire_weaver_snapshots` (`just save-snapshots`'s embedding `cp`), as it already was out of the save loop: it's the protocol itself, not an API other crates' introspection data reuses.
- Observing properties under resource arrays (API-63): each element of an array of traits is observed by its own path (`players(2).playback().observe_title(..)`), a device keeps `observe_elements` element tables per such level and ends the observers of a removed element; shared sub-level clients lose `const OBSERVE`. See the `ww_stream`, `wire_weaver_core`, `wire_weaver_derive`, `wire_weaver_client` and `ww_client_server` CHANGELOGs.
- The evolution checker compares a transparent wrapper of another `ww_stdlib` crate (`ww_block::Lease` in `ww_sd`) with the type it wraps as the same bytes, instead of reporting a wire break; a wrapper missing from that crate's snapshot is an error naming it. See the `wire_weaver_evolution` changelog.
- The evolution checker compares a dependency's type changed without a version bump (an unpublished `ww_error` 0.1.0) by its two definitions, so a same-bytes change no longer reads as a wire break in every crate that embeds it (EVO-67). See the `wire_weaver_core` and `wire_weaver_evolution` changelogs.
- The generated C readers of `fixed_layout` and `head_tail` types take a view checked against the buffer's length, so C parsing untrusted bytes can't read past them (SW-79, breaking for C users of those headers; see `shrink_wrap/CHANGELOG.md`).
- `ww_firmware_info`, `ww_user_info` and `ww_counters` type their bare numbers (the stdlib units survey): boot counts as `Count<units::Boot, u32>`, a device's name/notes length caps as bounded `Fixed<units::Byte, ..>` (wire change EVO-60, `ww_user_info` on wire `w2.0`), and `cnt` buffer sizes and word offsets as `Count<units::Word, ..>` / `Index<units::Word, ..>`. See the `ww_firmware_info`, `ww_user_info` and `ww_counters` changelogs.
- `ww_gpio`, `ww_gpio_hl`, `ww_pwm` and `ww_pin_diag` typed numbers (AGENTS.md "Numbers are typed"): `ww_gpio`'s
  `io_level` is `IoLevel` (`Fixed<Volt, Milli, u16>`, wire change EVO-64, new wire line `w2.0`) and its `Custom`
  mode/pull/speed/event payloads are `Index` of a new counted marker each; `ww_gpio_hl`'s pin indices are
  `PinIndex` (`ww_si::Index<ww_si::units::Pin, u32>`) and its `io_level` follows `ww_gpio`'s; `ww_pwm`'s duty
  fields are `Duty16`, `duty_bits` is `Fixed<Bit, One, u8>` and `PwmChannelInfo::group` is a new `TimerGroup(u8)`;
  `ww_pin_diag`'s point id is `Index<TestPoint, u16>`. Every change but `ww_gpio`'s `io_level` is wire-compatible.
  See the `ww_gpio`, `ww_gpio_hl`, `ww_pwm` and `ww_pin_diag` CHANGELOGs.
- `ww_adc`, wire-compatible: channel indices, converter resolution, capture/stream byte counts and sample-set counts are typed (`ww_si::Index`/`Count`/`Fixed`/`Bytes`) instead of bare integers (AGENTS.md "Numbers are typed"). See `ww_stdlib/ww_adc/CHANGELOG.md`.
- `ww_can_bus` says what its numbers mean (STD-114, wire change EVO-62, wire `w2.0`): time quanta, clock periods, ‰ shares, counted frames, buffers, filters and FIFOs, buffer, FIFO and filter indices, rates per second, `TxMarker`, `VcId` and `TtErrorLevel` instead of bare integers. See `ww_stdlib/ww_can_bus/CHANGELOG.md`.
- `ww_onewire` and `ww_uart` numbers are typed instead of bare integers (STD-113): a family code, byte counts, a
  pin index and a ROM search bit position in `ww_onewire` (on a new wire line, `w2.0`, EVO-61: the search
  bit position's added `1..=64` bound is the break), byte counts and an idle character count in `ww_uart` (same
  wire). See the `ww_onewire` and `ww_uart` changelogs.
- `ww_block` and `ww_sd`'s numbers are `ww_si` typed numbers instead of bare integers (P2401#11nov-0947b): `lba` and block counts `Index<Block, _>` / `Count<Block, _>`, sizes `Bytes`, `ww_block`'s write lease a `Lease` newtype (`ww_sd` depends on `ww_block` for it) taken as `Secs<u16>` by `claim`, `ww_sd`'s clocks `Fixed<Hertz, Kilo, u32>`, its times `Micros`/`Millis`, and its RCA an `Rca` newtype. Wire-compatible, both crates still unreleased. See the `ww_block` and `ww_sd` CHANGELOGs.
- A snapshot refreshed in place keeps the definitions it replaced (`api_snapshots/superseded/`), and the evolution checker compares a dependency's trait changed in place by its two definitions, so the frozen API lines of `tests/thermo_api` no longer read a same-bytes change of `ww_error::CommonError` as needing a new wire line (EVO-68). See the `ww_self`, `wire_weaver_snapshots`, `wire_weaver_evolution` and `wire_weaver_cli` changelogs.
- exact_units taken up to 109f3cf (counted markers Month, Interface, Retry and Request, UNIT-6; `defmt::Format` for `Niched`, `Null` and `Clipped`), in every Cargo.lock that has it; `ww_dfu`'s `StageLimits::in_flight` counts `Request`s. See the `wire_weaver_snapshots` changelog.
- `ww_dfu` on wire `w2.0` with typed numbers (EVO-65): steps, chunks, erase blocks and byte offsets as `Index`/`Count`/`Bytes`, ids and versions as newtypes, the anti-rollback floor a `SecurityCounter` apart from the release `ImageVersion`, `resume_from` split in two. The dfu transcripts decode generic types (`ww_self::generics::prepare`). See the `ww_dfu` and `wire_weaver_cli` changelogs.
- `ww_date_time` calendar fields are typed with their bounds (month and day as `IndexFrom1`, seconds and nanoseconds as `Fixed`, EVO-58, wire line `w2.0`): see the `ww_date_time` changelog.
- Generic parameter defaults that name another parameter's associated type work in APIs (API-65): `Niched<V, N>` without its storage, `T = <V as RawValue>::Raw`, resolved through exact_units' `impl RawValue` (see the `wire_weaver_core` changelog).
- `ww_client_server`'s numbers are typed (STD-115): observe periods `Micros<UNib32>`, budgets `Fixed<BytePerSecond, One, UNib32>`, byte grants, codec history and store sizes `Bytes<..>`, resource indices `Index<Resource, UNib32>`, missed sends `Count<Event, ..>`, clock epochs `Index<Boot, ..>`; the wire bytes are unchanged. See the `ww_client_server`, `ww_stream`, `wire_weaver_core` and `wire_weaver_client` changelogs.
- exact_units taken up to d6a7256; `ww_si` turns on its `fields`, `radiometric` and `nuclear` unit groups (see the `ww_si` changelog).
- Run-time scales in APIs (STD-116): `ww_si::RunScale`, `Scaled<U, T>` and `Ticks<T>` (exact_units NUM-42) walk into the model and have conformance cases; the dynamic client shows them as structs until CLT-71. See the `ww_si` changelog.
- Conformance cases for exact_units' `Fraction` with its exponent (NUM-33) and for `Magnitude`'s `m_u` and primes past `u32` (NUM-32); docs on a `Fraction`'s wire form in `docs/std_library/exact_units.md`.
- `ww_spi` typed numbers (STD-56): word size, byte lengths, register offsets and counts are `exact_units::Fixed`
  / `Bytes` / `Index` / `Count` instead of bare integers, `SpiRwBit::SetIsRead`/`ClearIsRead`'s bit gets its
  `Range<0, 7>` bound, and `io_level` moves from `ww_si::Quantity<Volt>` to `Fixed<Volt, Milli, u16>`; wire line
  `w2.0` (EVO-57). See the `ww_spi` CHANGELOG.
- `just jobs=N test` (also `test-all`, `lint`, `check`, and anything they call) caps `CARGO_BUILD_JOBS` and `NEXTEST_TEST_THREADS` at `N` for that run; without `jobs=`, both are left exactly as inherited.
- `ww_logic_analyzer` channel numbers, sample positions and amounts, capture memory, raw word width and trigger stage/condition counts are typed (`Index<Channel, u8>`, `Index<Sample, u32>`, `Count<Sample, u32>`, `Bytes<u32>`, `Fixed<Bit, One, u8>`, `Count<Item, u8>`), and `TriggerStage::SpiFirstByte::mode` is a `ww_spi::SpiMode` instead of a bare `u8` (wire change EVO-59, wire line `w2.0`). See the `ww_logic_analyzer` changelog.
- The evolution checker compares a dependency's changed definitions against a snapshot saved by an older wire_weaver too, and `ww api refresh-pins` / `just refresh-fixture-pins` (called by `just save-snapshots`) keep the `nucleo_g0b1re_api` fixture's pinned stdlib signatures in line: its tests pass a compatible stdlib change and fail a break, and nobody edits signature bytes by hand (EVO-70). See the `wire_weaver_evolution` and `wire_weaver_cli` changelogs.
- A `#[cfg]`'d-out enum variant reads as the enum's `#[future_version]` variant when it has one (see `shrink_wrap/CHANGELOG.md`).
- Firmware leaves out multi requests and counted/reliable streams it doesn't serve (SRV-60): `ww_client_server` features `multi` and `streams` (on with `std`), `ww_stream`'s `streams`; a left-out or newer request kind reads as `RequestKind::Unknown` and is answered "not supported", same wire. See the `ww_client_server`, `ww_stream`, `wire_weaver_core`, `ww_hub` and `ww_defmt_logger` changelogs.
- Capability limits bounded by their `MAX_*` consts (EVO-72, P2401#13nov-0531): `ww_i2c` (wire `w2.0`, new counted unit `Watch`), `ww_user_info` and `ww_spi` (wire `w3.0`) carry each limit documented "at most `MAX_..`" as `Count`/`Bytes<T, Range<.., { MAX_.. as i64 }>>` in the smallest storage that holds it; `ww_dfu`'s `max_piece` names its const. The walker reads `EXPR as INT` in a const argument, checked to fit. exact_units taken up to 7b6cc3c (`Count`/`Bytes` take a bounds parameter). See the `wire_weaver_core`, `ww_i2c`, `ww_user_info`, `ww_spi`, `ww_dfu` and `ww_i2c_hl` changelogs.
- Resource paths are typed (STD-115): `ww_client_server`'s request and event paths, `MultiIndex::List`, generated index chains and the clients' paths are `ResourceIndex`es, the same bytes (conformance cases `client_server.*` hold the old bytes); server dispatch measured at the same instructions per request and code within 4 B, see `ww_stdlib/ww_client_server/CHANGELOG.md`, `wire_weaver_core/`, `wire_weaver_client/`, `ww_stream/`.
- `#[no_unit_hint]` accepts a reason (TOOL-35: `#[no_unit_hint = "reason"]`, or per method argument), which
  `ww api check --strict` and `ww api scaffold --strict` refuse to be bare or empty, naming the item and the
  form to use instead; `Check::assert` refuses the same way when opted into with `strict(true)`, never from
  `require_current(true)` alone (external users copying the documented `tests/evolution.rs` template aren't
  forced into writing a reason). Our own repo's in-repo evolution tests opt in explicitly. Every existing
  `#[no_unit_hint]` in the repo (`ww_can_bus`) got one. See the `wire_weaver_core`, `wire_weaver_evolution`,
  `wire_weaver_cli` and `ww_can_bus` changelogs.
- The generations of the frozen hello come from one place (EVO-71): `shrink_wrap`, `ww_framer`, `ww_link` and `ww_client_server` declare a wire version in `Cargo.toml` like every other crate on the wire, and their `GENERATION` is its line, read at compile time by a `const fn` (no build script). The hello bytes are unchanged; `ww_link`'s link setup payloads are snapshot-checked now. See the `shrink_wrap`, `ww_framer`, `ww_link` and `ww_client_server` changelogs.
- `ww api check` and `ww api save` compare definitions, not the order the walker reached them in: moving types or a `#[ww_trait]` from `lib.rs` into a `pub mod` is no change and asks for no bump (EVO-75), and a trait in its own `pub mod` keeps its root item in a crate snapshot (EVO-74). See the `ww_self`, `wire_weaver_core` and `wire_weaver_evolution` changelogs.
- Compressed streams: the device declares the codec, the host decodes it (EVO-73). `StreamOpen` carries one `raw` bit instead of the host's codec offer, `StreamCodec` reads a newer codec as `Unknown` and the host then opens the stream again with `raw`. Wire break; see the `ww_client_server`, `ww_stream`, `wire_weaver_core` and `wire_weaver_client` changelogs.
- `ww_recorder`, `ww_can_bus`, `ww_i2c` and `ww_dfu` each split their single `lib.rs` into topic modules, every public path kept the same via re-exports (P2401#13nov-0647b). See those crates' changelogs.
- `docs/features_today.md` no longer reads `exact_units`' `FEATURES.md` from the git checkout `Cargo.lock` pins: a feature landing there turned the next wire_weaver landing red for a tracker this repository doesn't own. The Standard library area now links to `exact_units`' own feature tracker instead of listing its items (P2401#15nov-1304). See the `tests/features_page/entries.md` diff; `FEATURES.md`'s DOC-9 says what the page covers now.
- `ww_tape` chunk blocks (STD-118): self-locating heads, 4 KiB aligned payloads, CRC per 64 KiB segment, salvage of damaged chunks. See the `ww_tape` changelog.
- `ww_tape::TypeRef` and `TypedItem` are `Eq` and `Hash`, through a new `Hash` on `shrink_wrap::RefVec`. See the `ww_tape` and `shrink_wrap` changelogs.
- `ww_tape` v2 index, finish, tail, tape pieces and a positional reader for WASM (STD-122, STD-123, STD-124). See the `ww_tape` changelog.
- The docs highlighter (DOC-11) is vendored from ww_lsp, checked by `tests/docs_highlight`; it now marks `sink!`, `batched` and every exact_units alias and origin.
- `ww_tape` event time codec (STD-120): starts as a linear frame of reference per 128 items, three end modes, packed flags, SIMD bit-pack kernels, salvage. See the `ww_tape` changelog.
- `ww_tape` describe copies (STD-122): a reader takes no sticky state from them, so `ww explain` no longer prints a stale session at a capture's end. See the `ww_tape` and `wire_weaver_client` changelogs.
- `ww_tape` series tracks (STD-127): `TrackDef` kinds, `SeriesDef` from exact_units types, segment records for gaps and prefix changes. See the `ww_tape` and `ww_tap` changelogs.
- `ww_tape` payload codec (STD-126): bit-packed payload lengths, raw or lz4 payloads, salvage item by item. See the `ww_tape` changelog.
- `ww_tape` series summaries across a change of scale (STD-128): nodes at a common scale, each block states its scale. See the `ww_tape` changelog.
- `ww_tape` format provisions (STD-129, breaking): run tags, gaps on raw media, duplicates, describe copies, coded bodies, reserved codes. See the `ww_tape`, `ww_tap` and `wire_weaver_client` changelogs.
- Crate snapshots list traits, types and crates in a canonical order, not source order (EVO-77): moving or reordering code no longer makes a snapshot stale. The `ww_stdlib`, `ww_global`, `ww_tap` and exact_units snapshots are saved again, order only; nothing is in use, so this needs no compatibility step. See the `wire_weaver_core` and `wire_weaver_snapshots` changelogs.
- Zero-cost check (TEST-34): `just zero-cost BASE_DIR` compares API bundle digests and firmware section hashes of a base checkout and this tree. A development tool, no crate changes.
- `ww_tape` sample codecs (STD-119): raw device formats, delta bit-packing and lz4 payloads, read in place. See the `ww_tape` changelog.
- `ww_tape` hardening (STD-131): no panics on file bytes, checked arithmetic, `FromFile` and named caps; float codecs other than ALP move to the benchmarks; `ww_tape_fuzz` builds hostile blocks per decoder and replays its seeds in `just test`. See the `ww_tape` changelog.
- Keyed resource arrays (API-67): `keyed!(flow by FlowKey)` in the model and parser, `ww_keyed::KeyEvent`; server, client and evolution follow. See the `ww_self`, `wire_weaver_core` and `ww_keyed` changelogs.
- The book gets a Tape chapter (`docs/tape/`): what a tape file holds, how events and series store time, and what survives damage, with the measurements behind the format.
- Evolution of keyed arrays (EVO-78): the checker and `ww api diff` know `keyed!`; `ww api tree` shows it on the array line. See the `wire_weaver_evolution` and `wire_weaver_cli` changelogs.
- Transfer curves (STD-112, EVO-63): exact_units' `codec::Transfer<Q, C>` (a 10-bit PQ pixel, `Coded<Transfer<Narrow10, Pq>, ..>`) works in an API. The model has `MarkerDef::Curve` and `MarkerDef::Transfer`, the walker reads a curve's definition from source, and the dynamic client and Python read a code's signal and the light it means (`CodedType::light`, `ww.Quantity.light`). See the `ww_self`, `wire_weaver_core`, `wire_weaver_client`, `wire_weaver_py` and `wire_weaver_snapshots` changelogs.
- Identity name of a renamed resource in `ww_self` (INT-17): `ApiItem::identity`, the oldest `#[moved_from]` name; bundles without a rename keep their bytes. See the `ww_self`, `wire_weaver_core` and `wire_weaver_snapshots` changelogs.
- Server of a keyed array (SRV-62): `index_of`, `key[]` and the `keys` stream generated, `ww api scaffold` prints the handlers. See the `wire_weaver_core` changelog.
- The layer lint also checks that no API crate (`layers.toml` `[api] crates`) reaches the runtime through its normal dependencies (API-68, TEST-36); the one open edge, `ww_board_info` to `ww_settings`, is allow-listed.
- Layer lint (R9, TEST-36): `/layers.toml` gives every crate of every workspace in the repo a target layer, 0 to 6 (the architecture layers plan); `tests/layers_lint` reads each workspace's `cargo metadata` and fails on a crate missing from the table or an un-allow-listed edge from a lower layer to a higher one. 22 of today's upward edges are allow-listed under the refactor (R4, R7, R8) that removes them.
- Client of a keyed array (CLT-72): `flow_by(&key)` through a key cache per keyed array. See the `wire_weaver_core` and `wire_weaver_client` changelogs.
- `ww_tape` track identity by name path (STD-125): `track_key` over names, indices and keys, `TrackDef.keys`. See the `ww_tape` and `ww_tap` changelogs.
- The borrowed derive no longer pads an empty `RefVec<u8>` field to a byte (SW-81): such a value read back corrupt or failed. See the `shrink_wrap` changelog.
- `ww_timebase` and `ww_client_server` leave `ww_stdlib/` for the repo root, beside `ww_link` and `ww_framer` (architecture-layers.md R5): they are framework by content, not standard APIs; names and versions unchanged, their `repository` metadata now points at `wire_weaver` instead of `ww_stdlib`. See the `ww_timebase` and `ww_client_server` changelogs.
- `GlobalTypeId` moves from `ww_global` into `ww_version`, which no longer depends on the id ledger. Same wire. See the `ww_version` and `ww_global` changelogs.
- `ww_crc` (TR-31): one CRC crate with feature-sized tables for `ww_framer`, `ww_link`, `ww_block`, `ww_settings` and `ww_stream`; `ww_link` drops its `ww_block` dependency. See the `ww_crc`, `ww_framer`, `ww_link`, `ww_block`, `ww_settings` and `ww_stream` changelogs.
- `examples_mcu/mcu_qemu`'s `qemu-global-paths` bench uses a framework-only fixture, `tests/global_paths_api` (`alpha` plus `ww_timebase::Clock`, kept for its real `ww_global` compact id), instead of `ww_dfu` (R10, `architecture-layers.md`).
- `examples_mcu/mcu_qemu`'s `qemu-counted-stream` bench (renamed from `qemu-ww-gpio`) uses a framework-only fixture, `tests/counted_stream_api` (`group[].item[].event`, a counted stream under a 2-level index), instead of `ww_gpio` (R10, `architecture-layers.md`).
- `tests/thermo_api` 6.0.0 (breaking, R7): `indication` on every root (`wire_v1`, `wire_v2`, `wire_v3`) is a local `common::Indication`, not `ww_indication::Indication` (`ww_stdlib` is leaving this repo); a trait-identity change, so each root takes a new wire line (`wire_v1` w1.2 -> w5.0, `wire_v2` w2.1 -> w6.0, `wire_v3` w3.0 -> w7.0, chosen past the sentinel line 4 `tests/thermo`'s `a_fourth_line_is_refused` already uses). Nothing in use.
- Snapshots found by crate name and version through `ww_snapshots` (EVO-80); `wire_weaver_snapshots` is gone. See the `ww_snapshots`, `wire_weaver_core`, `wire_weaver_evolution`, `wire_weaver_client`, `wire_weaver_cli`, `wire_weaver_py` and `ww_self` changelogs.
- `ww_tape` series summaries in one pass with typed kernels (STD-133), integers up to 32 bits 5 to 11x faster; `just bench-summaries` measures them. See the `ww_tape` changelog.
- `ww_tape` resume after a crash, memory sinks and describe additions (STD-132, breaking). See the `ww_tape` changelog.
- **Breaking:** the standard library moved to vhrdtech/ww_stdlib: its API crates, `ww_bus_slave`, `ww_defmt_logger`, `ww_gpio_hl`, `ww_i2c_hl`, `ww_report`, `ww_pin_probe`, `ww_std_cli`, tests, examples, board bins and pages; take them by git there.
- The book assembles ww_stdlib's pages and tracker from its `main` branch: `book_sources.toml` takes git sources. See the `ww_book` changelog.
- Framework tests no longer read standard library crates: `tests/skipped_dep_api` and `skipped_root_api` stand in; `ww` takes `ww_std_cli` by git. See the `ww` changelog.
- `pins::refresh` gets back a test fixture free of `ww_stdlib`, lost when `nucleo_g0b1re_api` moved out. See the `wire_weaver_evolution` changelog.
- `tests/layers_lint` reads only this repository's workspaces: ww_tools and `layers.toml`'s `[outside]` table are gone, every other check stays.
- **Breaking:** `ww_tools/` (the `ww` binary and the `wire_weaver_wheel` Python wheel, layer 7) moved to vhrdtech/ww_tools, with TOOL-39; `just install`, `just install-cli` and `just deploy` are gone here, install with `cargo install --git https://github.com/vhrdtech/ww_tools ww`; `cargo ww` runs the generic commands only. See the `wire_weaver_cli` and `wire_weaver_py` changelogs.
- **Breaking:** `ww`'s global `--monitor` and `--capture` flags are removed (TOOL-14); see the `wire_weaver_cli` changelog.
- **Breaking:** a client reports each link to the `Tap` its `ClientConfig::tap` source makes; no default recorder (TR-14). See the `wire_weaver_client` changelog.
- A `#[ww_trait]` crate taken by git builds again over a build directory kept from an older commit; see `ww_snapshots`.
- The crate walker finds a `[patch]` in an `include`d Cargo config file or a `--config`; see `ww_snapshots`.
- The lock takes `ww_tape` 7dbddf7: the Tapes pages match the code and carry figures; no other crate moved.
- The Tapes chapter lists all ten ww_tape pages; `figures.css` themes the chapter's SVG figures in light and dark.
- ww_tap's `LinkKey` and track names without std, and the tap decoder's record input; see `ww_tap`, `wire_weaver_client`.
- The rustdoc trait of an API shows a keyed array's key companion (API-67); see the `wire_weaver_derive` changelog.
- Every crate inherits the workspace lints (`[lints] workspace = true`); cargo 1.100 warned about 144 crates without it.
- Dependencies cargo 1.100 reports unused are gone; `ww_device` and `wire_weaver_cli` changelogs name theirs.
- The conformance corpus runs through Python here again: `tests/conformance_py` builds `wire_weaver_py` of the checkout (TEST-23).
- `rust-toolchain.toml` pins Rust 1.100.0 for local builds and CI; `just lint` fails on cargo's own warnings, as CI does.
- The crate walker finds a git dependency fetched under two URLs (https and ssh) in the checkout Cargo built; see `ww_snapshots`.
- **Breaking:** snapshot files carry model format 0.4.0 and a file of another format is refused with the re-save step (EVO-82); every stored snapshot was re-saved. See the `ww_self`, `ww_snapshots` and `wire_weaver_evolution` changelogs.
- The hub records (SRV-64): `ww_hub_api::Captures`, `ww_hub::CaptureHost` injected by the hosting program, `Command::SetTap`; see the `ww_hub_api`, `ww_hub`, `wire_weaver_client`, `wire_weaver_cli` and `wire_weaver_py` changelogs.
- New crate `ww_dns_sd` (TR-32): WebSocket servers announce themselves on the LAN over DNS-SD as `_wireweaver._tcp`; see its changelog.
- Keep-trying connections (CLT-75): a client that connects when the device comes up and reconnects by itself; see `wire_weaver_client`.
- The evolution checker and `ww api` walk a dependency's checkout by the current workspace's Cargo.lock, not the checkout's own; see `ww_snapshots`.
- The `minimal-shrink-wrap` example's package renames to `minimal_shrink_wrap`, matching every other crate's underscore convention.
- The README carries a generated crate table and a crates.io/docs.rs badge for every published crate, plus a book badge.
- Every crate has a README, crate-level docs, and a comment on every cargo feature; see each crate's own changelog.
- `cargo doc --workspace --no-deps` builds without warnings: six stale intra-doc links to feature-gated items now read as plain code.
- Every `tests/*` crate also has a README and a Cargo.toml description naming what it tests.
- `wire_weaver_client` drops its empty `can`, `i2c` and `uart` features; see its changelog.
- Dependencies: `cnt_core` by git from romixlab/cnt, zbus 6 for `ww_dns_sd`, tokio 1.54.1 (RUSTSEC-2026-0384), rustix 1.1.6 (RUSTSEC-2026-0486).
- New crate `wire_weaver_client_benchmarks` with `just connect-bench` (CLT-79); a dropped client no longer blocks a tokio worker for 50 ms; see `wire_weaver_client`.
- Shared handlers (SRV-65): `receiver_model` makes calls and reads run side by side through `&self`; see `wire_weaver_core` and `wire_weaver`.

### Added

- w0, the design line (EVO-41): a new API starts on `w0.0`, where breaks need no new line, no snapshots are kept, `#[since]` is refused and a client checks the device's introspection data instead of trusting a revision; the first release moves to `w1.0`. See `wire_weaver_evolution/`, `wire_weaver_core/`, `wire_weaver_client/`, `wire_weaver_cli/` and `ww_stdlib/ww_version/` CHANGELOGs.
- Evolution checker findings on a new wire line (EVO-33): the root's own unchanged traits are not breaks of their own, and every difference of a field is reported, scale and storage together. See `wire_weaver_evolution/CHANGELOG.md`.
- The C requantize rounds floats exactly, as `exact_units` does since NUM-30: one rounding from the float's bits, not a product in doubles and a cast; new corpus cases at the `f32` edge. See `shrink_wrap/c/` CHANGELOG.
- The evolution checker derives both bumps (EVO-27): `ww api check` says which wire version (`w2.3` -> `w2.4` for an addition, `w3.0` for a wire break, none for a Rust-only break) and which crate version a change needs, and fails when either is not bumped enough or a `#[since]` is newer than the wire version. See `wire_weaver_evolution/` and `wire_weaver_cli/` CHANGELOGs.
- Frozen hello in link setup (EVO-23): a few plain bytes at fixed positions open every link, with one generation byte each for the framer, link, shrink_wrap and API model, so a host and a device that can't talk name the layer and who should update instead of failing on a decode error or a timeout. `GetDeviceInfo` became `Hello` (wire break). See `ww_link/`, `ww_device/`, `wire_weaver_client/`, `shrink_wrap/`, `ww_framer/` and `ww_stdlib/ww_client_server/` CHANGELOGs.
- Arguments that evolve (EVO-22): methods and stream functions take trailing arguments with a default (`#[default = ..]`, implicit for `Option`, `Vec` and `String`), and an argument list can become a struct with `#[flatten]` without changing a byte. `ww api check` compares arguments like trailing struct fields and says when only Rust callers break. Breaking for introspection data and snapshots (`ww_self::Argument` gained two fields). See `ww_self/`, `wire_weaver_core/`, `wire_weaver_derive/`, `wire_weaver_evolution/`, `wire_weaver_client/`, `wire_weaver_py/`, `wire_weaver_cli/` and `wire_weaver_snapshots/` CHANGELOGs.
- The no-float firmware guard (TEST-33) is a gate in `just test` (`just no-float-guard`): `ww_si`'s device operations link no `f64`, 128-bit or slow-path code, and no `f32` where a firmware didn't opt into floats. See `ww_si/` CHANGELOG.
- `exact_units` taken at b114829 (STD-99, LVL-3): levels and their rates as quantities (`Neper`, `Decibel`, a loss
  base so a cable's dB/100 m never flips sign, damping, Beer-Lambert, dB/(cm·MHz) for ultrasound), reachable as
  `ww_si::..` through the existing `units` re-export; the crate walker learns the new `unit!` syntax
  (`counted(Base)`, `ln2`/`ln10` exponents) and `exact_units`' `Phase<A>` marker (STD-100, found on the way). See
  `wire_weaver_core/`, `ww_self/`, `ww_si/` and `wire_weaver_snapshots/` CHANGELOGs.
- Recording a board rework from any host (STD-98, TOOL-28): `ww_board_info` reworks are numbers (`ReworkId(u16)`, per board revision), the optional `BoardInfo::set_reworks` records them (all or nothing, dry run, refuses a number the firmware doesn't know), `REWORKS` lists an applied number the firmware doesn't know with `title: None`, and `ww_board_info::table` answers both from a firmware's own table. `ww board rework set N...` / `clear N...` call it on any device, `--dry-run` for a check, an unknown number shown with the numbers the firmware knows. Breaking for `ww_board_info` 0.3.0 (never published): devices implementing `BoardInfo` add `"board.set_reworks"` to `omit` or implement it. See `ww_stdlib/ww_board_info/CHANGELOG.md`, `ww_report/CHANGELOG.md`, `wire_weaver_cli/CHANGELOG.md`.
- WireWeaver syntax highlighting in the docs site (DOC-11): `docs/javascripts/ww_highlight.js`, run client-side on every page through Zensical's `document$` observable, colours `property!`/`method!`/`stream!` and their `ro`/`rw`/`wo`/`observe` access modes, WireWeaver attributes (`#[ww_trait]`, `#[derive_shrink_wrap(..)]`, `#[errors(..)]`, `#[optional]`, `#[default = ..]`, `#[flag]`, `#[slot]`, `#[future_version]`, `#[wire(..)]`) and exact_units' unit, prefix, origin and wrapper names inside the already-Pygments-highlighted ` ```rust ` blocks. No Pygments plugin, no Python at build time: Zensical's own highlighting stays untouched. Token lists live in `docs/javascripts/ww_tokens.json`, checked against exact_units' `src/units.rs`/`src/fixed/prefix.rs`/`src/point/origins.rs` and reusable by `ww_lsp` and an editor grammar. Colours reuse the theme's `--md-code-hl-*-color` variables, so light and dark palettes both work without new fixed colours.
- `exact_units` taken at 8584aad (STD-84): `Minute`, `Hour`, `Day`, `Week` and the `UnixEpoch` origin, with `Secs`, `Minutes`, `Hours`, `Days` and `UnixSecs`/`UnixMillis`/`UnixMicros`/`UnixNanos` reachable as `ww_si::..`. See `ww_si/CHANGELOG.md`.
- `exact_units` taken at d28ec86 (STD-85): `Count<Of, T>`, `Percent`/`Permille`, `Kibibytes`/`Mebibytes`/`Gibibytes`, `Hz`, and counted `Line`/`Row`/`Record`/`Entry` beside `Item`/`Sample`/`Frame`/`Packet`, all reachable as `ww_si::..`. See `ww_si/CHANGELOG.md`.
- Kinds of quantity that share a dimension (STD-68, first piece): a voltage gain V/V, a current gain A/A, a power gain W/W and a duty cycle no longer convert into each other, nor a transimpedance V/A into Ω (exact_units `Unit::KIND`, checked at compile time). The kind is in the API model (`MarkerDef::KindUnit` for `Ohm`, `Siemens`; a quotient's kind from the same rules), the evolution check compares it, a conformance case covers it; gains have dB by their kind (20·lg or 10·lg, first piece of STD-67). See exact_units', `ww_self/`, `wire_weaver_core/` and `wire_weaver_evolution/` CHANGELOGs.
- `#[wire(W)] field: T` in `derive_shrink_wrap` (DER-19): a plain integer field in Rust written as a narrower or variable-length wire type (`#[wire(I4)] offset: i8`, `#[wire(UNib32)] count: u64`), range-checked on write and read, also in `Series` columns and as `#[cfg_attr(pred, wire(W))]` for API crates with shrink_wrap optional. See `shrink_wrap/CHANGELOG.md`.
- Types from a crate that isn't a ww API crate (API-60): the walker walks and snapshots it, and generated code names its types through a re-export (`ww_si::exact_units::..`) when the generating crate doesn't depend on it; with `shrink_wrap` optional, its `#[cfg_attr(feature = .., derive_shrink_wrap(..))]` items are read with the features Cargo builds it with. See `wire_weaver_core/CHANGELOG.md`.
- Clock sync fits know how wrong their rate can be at most (`Fit::rate_bound_ppb`); the `io_timebase` tests no longer fail on a loaded PC. See `wire_weaver_client/CHANGELOG.md`.
- Live link handover to the ww hub on Linux (CLT-44): a program holding a USB device directly hands its open link to the hub when another program wants the device, instead of releasing it: the hub goes on with the same link, the device sees no reconnect, and the program goes on through the hub after a pause of a few milliseconds with its calls in flight answered and its streams going on. Rolls back when the hub dies before it holds the device; other OSes and media keep CLT-43's release and reopen. See `wire_weaver_client`, `ww_hub`, `ww_hub_api`, `ww_framer`, `ww_local_socket` changelogs.
- Polite handover to the ww hub (CLT-43): a command-line tool, notebook or test holding a device directly hands it to the hub when another program wants it (`ClientConfig::allow_handover`, on by default for those kinds), and both go on through the hub; the holder reconnects by itself after a gap of a few milliseconds (release and reopen; on Linux a live handover, CLT-44). A GUI or service says no, and the other program's error names it. Simulated single-host devices on a local socket take part with `ClientConfig::ipc_exclusive()`. See `wire_weaver_client/CHANGELOG.md`, `ww_local_socket/CHANGELOG.md`.
- Reconnect after a hub restart (CLT-40): a program reaching its device through the ww hub connects again by itself when the hub exits, crashes, is killed, hands over or lends the device, starting a hub if needed; counted and reliable streams, observed levels and sinks resume, calls in the gap fail with `Disconnected` and are never sent again, `Commander::connection_events()` tells the app. Calls made while no event loop runs fail at once (CLT-36). See `wire_weaver_client/CHANGELOG.md`.
- Hub version skew and handover (SRV-30): clients say their `ww_link` and `ww_client_server` versions in the preamble (a skippable trailer), the hub serves every compatible version and refuses others naming both sides and the fix; a program whose own hub is newer than the running one has it hand over, only strictly newer replaces older. See `ww_hub/CHANGELOG.md`, `ww_local_socket/CHANGELOG.md`.
- Device-wide exclusive access and lending through the ww hub (SRV-32): a claim on a device's root takes it whole for one program (other programs' calls and writes refused naming it, clock steering paused), which `ww dfu` does by itself; `ww hub lend DEVICE -- CMD` has the hub close a device for probe-rs, dfu-util or a terminal and opens it again after. See `ww_hub`, `ww_hub_api`, `wire_weaver_client`, `wire_weaver_cli` changelogs.
- The ww hub from Python and notebooks (TOOL-18): the `wire_weaver_py` wheel carries the hub, `python -m wire_weaver.hub` serves it (found by `connect()`'s hub routing the same way as a Rust `ww` executable), `connect(hub_device=...)` reaches a device through the hub, `wire_weaver.hub()` connects to the hub's own API through the dynamic client. Fixed on the way: `connect_blocking()` (used by Python, blocking test helpers) never reached a local socket or the hub (a missing `InterfaceKind::Ipc` branch).
- Clock sync in the ww hub (SRV-31): the hub steers every open device serving `ww_timebase::Clock` with host sync onto the PC's UTC and keeps it open for a sync linger (30 min) between short commands; `ww_hub_api::ClockSync` (devices, on/off, linger, stats stream); a per-device rate cache shared with direct-mode programs, so a known device is steered after its first reading; steer points name their steerer and a device follows one at a time (`ww_timebase::Steerer`); `ww sync` shows the hub's steering when a hub runs. Details in `ww_hub/`, `ww_hub_api/`, `ww_clock_sync/`, `ww_stdlib/ww_timebase/` and `wire_weaver_cli/` CHANGELOGs.
- Hub routing in `connect()` (CLT-39, `wire_weaver_client` feature `hub`): direct by default, through the ww hub when it already holds the device or after repeated short connections (3 within 60 s, shell-launched calls weighted), `HubMode` `Auto` / `Prefer` / `Required` / `Direct` (`WW_HUB`); the hub is started by the client when needed (start lock, newest hub executable, readiness by polling its socket). Lock files show the holder's client metadata. `ww hub take`.
- `ww hub status | stop | who | keep` (TOOL-17): look at and steer the per-user hub, see who holds each device with or without a hub, `ww list` through a running hub; completions with live device keys. Details in `wire_weaver_cli/CHANGELOG.md`.
- The ww hub process and its API (SRV-28, crates `ww_hub`, `ww_hub_api`, `ww hub serve`): one per user, the devices plugged in and who holds them, the connected programs, events; device tunnels come next (SRV-29).
- Device tunnels in the ww hub (SRV-29): several programs use one device at once through the hub (`ClientConfig::hub_device(key)`), each with its own link and seqs; streams opened once and fanned out, observed properties merged, introspection cached, slow clients' stream data dropped and counted, devices opened on demand and closed after a linger. Throughput as direct; a small request and its answer take 10-25 % longer over USB (two more process wakes).
- Local socket transport (TR-16): a device served by another process on the same PC, over a user-only Unix socket or named pipe (new crate `ww_local_socket`, `wire_weaver_client` feature `local_socket`, `ClientConfig::ipc_path`); the base of the planned ww hub (SRV-13).
- Device holders registry (CLT-38, `wire_weaver_client::holders`): every program opening a USB interface or RTT
  probe claims an OS file lock on `<runtime dir>/ww/holders/<key>.lock` first, so a busy error can name who
  already holds the device (program, pid, since) instead of the usual generic USB/probe error, and on Linux a
  non-WireWeaver holder is found by scanning `/proc`. The lock-file-per-device shape is what the planned per-user
  hub (SRV-13) will use too, to know which devices it already holds.
- Typed API metadata (SRV-34, first part): `#[claim(exclusive | shared | observe)]`, `#[shares(pins = "..",
  peripherals = "..")]` and `#[label("..")]` on items and traits, checked when the API is loaded and carried in
  introspection as data (`ww_self::Meta`), shown by `ww api tree`. The stdlib IO traits are claimable
  (`ww_can_bus`, `ww_uart`, `ww_i2c`, `ww_spi`, `ww_gpio::Bank`, `ww_dfu`, `ww_pin_diag`). `docs/api/metadata.md`.
- Per-resource claims through the hub (SRV-34): a program claims a bus, port or the whole device (`claims` group of
  the hub's API), and the hub answers other programs' calls and writes there with `Common(InUse)` naming it, while
  their reads and streams keep going; a claim goes with its program (crash included) or at its ttl.
  `docs/transport/hub.md`.
- `ww dfu flash` (CLT-33): a whole update of a chunky device in one command, with `chunky_ww_host` from
  chunky_mcu_updater: an ELF or binary sealed for the device, a delta plan, pipelined steps with a progress bar,
  reboot into the trial, follow by serial number, the device's confirm or revert. `ww dfu status`, `confirm`,
  `revert`. `PreparedCall::send` → `PendingCall` in `wire_weaver_client` sends now and awaits the reply later.
  `ww_dfu::NodeInfo` carries `product_id` and `seal` (STD-12).
- Frame prefix and link setup token (TR-15, wire change of the link): `ww_framer` writes an optional per-frame
  prefix (`SeqPrefix`: 4-bit frame counter, 2-bit session epoch) and tells lost, duplicated, reordered and stale
  frames apart; checksums cover prefix and head too. The host picks a random 64-bit token per connection, the
  device echoes it and starts a new framer session on `GetDeviceInfo`, and the host drops everything before its
  reply, so nothing of a previous session is taken for the new one.
  Per medium (`ww_link::Framing`): USB without a checksum and without a prefix (a frame counter as an optional
  diagnostic, told by the interface protocol), UDP with the frame counter and a CRC-32 (the one of `ww_block`) on
  every message; `ww stats` counts lost, duplicated and reordered frames.
- `BoardInfo::REWORKS` (STD-24, `ww_board_info` 0.3.0): an optional list of the reworks of a bring-up board (`id`,
  `title`, `applied`), so a unit says which patches of its PCB revision it has; `ww info` and `ww report` print it.
- `ww pins test` / `ww pins list` (TOOL-15, crate `ww_pin_probe`): shorts to GND, to the supply and between points,
  and pulls, on any device serving `PinDiag` at any path; points by names, ids, ranges and globs, plan files with
  expectations (`--plan`, `--save`), every point released at the end.
- `ww_pin_diag` (STD-47): one generic trait for pin tests, `PinDiag { const POINTS; set; read; release_all }`, so
  one host tool finds shorts, pulls and floating pins on any board; the firmware keeps its board's rules and refuses
  with `NotCapable`, `Common(InUse)` or `Refused { rule }`. `ww_interned` (STD-48): `Interned { Id, Text }`, names
  and reasons sent as an index into the firmware's string table, resolved from its ELF on the host. Docs page
  `ww_pin_diag.md`, test pair `tests/pin_diag`.
- `ww explain WHAT HEX` (TOOL-9): which bits of a buffer hold which value, as a tree of every field with its bit
  range (front bits and back nibbles of lengths and sizes), raw bits, type and decoded value, padding included, and
  a hex map coloured by field. WHAT is a type, a method's arguments (`--return`: its return value), a property's
  value or a stream's item; the API comes from the device, `--crate` or `--bundle`. The library side is
  `ww_self::explain` (`explain`, `explain_fields`: `Part`s with their ranges, for a GUI later), on top of
  `shrink_wrap::BufReader::cursors_in`.
- Values and calls as Rust expressions (TOOL-9): `ww explain Config --value 'Config { mode: Mode::Fast, gains: [1.0,
  2.5] }'`, `ww explain 'motor.set_speed(1.5, Dir::Cw)'`, `ww explain 'motor.limit = 3'` encode first, then explain.
  Literals take the field's type (`5` is a `u16`, a `ub3` or an `f32`), errors name the field (`argument a: 200 is
  out of range for ub7`). Library: `ww_self::expr` (feature `expr`): `parse_value`, `value_from_expr`, `parse_call`.
- `ww_si` quantities in those expressions (TOOL-9): `q!(3300 mV)`, `q!(1.2e-4 N*m/(rad/s))`, `q!("20 °C")`, or a
  plain number in the unit itself. Library: `wire_weaver_client::expr` (the `ww_self::expr` reader with quantities,
  through its new `Hook`), `quantity::parse_quantity`.
- Whole messages explained (TOOL-9): `ww explain request HEX`, `ww explain event HEX [--for PATH]` and `--request`
  (the request a call, write or read is on the wire) show the `ww_client_server` envelope field by field and the
  payload inside it by its type. Library: `wire_weaver_client::envelope`, `DynResource::descend` (a resource from a
  request's absolute path).
- `explain` in the wire-format conformance matrix (TEST-23, TOOL-9): every corpus case's value written as a Rust
  expression and read back before it is encoded, and the golden bytes explained with every bit in exactly one part.
  For it `ww_self::explain` now shows padding at the end of values and before nested ones, a sparse struct's slot
  header and bytes skipped from a newer version as parts of their own, and `ww_self::expr::to_expr` writes a value
  as a Rust expression. Found and fixed on the way: `i128::MIN` didn't read back, generic structs printed with their
  arguments (`Timed<u16> { .. }`).
- Wire-format conformance matrix (TEST-23): one corpus of cases (`tests/conformance/corpus.json`: type, value,
  golden bytes) run by `just test` and CI through every wire-format implementation: the Rust derive, the `ww_self`
  dynamic client, Python and C (the runtime, the generated `fixed_layout` and `head_tail` readers). Gaps are marked
  per case and listed in `docs/serdes/conformance_matrix.md`; it replaces the planned codegen IR (API-25 dropped).
  It found `fixed_layout` types rejected in APIs (fixed in `wire_weaver_core`) and unknown enum variants failing in
  Python (fixed in `wire_weaver_py`). See `docs/serdes/conformance.md`.
- Two guards on the conformance corpus: `frozen_bytes` (TEST-24) fails `just test` when a case's `bytes`,
  `direction` or `bytes_from` changed, or the case disappeared, since the baseline commit (`CONFORMANCE_BASE` when
  CI sets it to the pushed range's prior commit on a push to master, else the merge base with main) — a hand edit
  or a reset to `"?"` used to re-seal silently. The baseline is parsed with a minimal, forward-compatible schema
  so a field added or renamed since doesn't turn the guard off; a baseline that isn't a corpus at all fails loudly
  instead. The escape for a deliberate wire change is a new or reworded `"wire_change": "EVO-n / reason"` on the
  case (reusing the same mark for a later, unrelated change doesn't count), shown in the matrix report. `coverage`
  (TEST-25) fails when a wire-relevant `ww_self::Type` variant or `shrink_wrap_derive` directive is exercised by
  no case and not listed as a gap; found two variants no prepared bundle ever carries (INT-11) and two directives
  with no case yet (SW-67). Both depend only on the repo's own git, print why and pass when there is nothing to
  compare (no git, a shallow clone, the corpus being new). See `docs/serdes/conformance.md`.
- shrink_wrap / ww_self: a dynamic `Series` writer (CLT-29): `ValueOwned::ser_shrink_wrap_dyn` / `ser_series_dyn`
  write a `Series` from its items with the bytes the typed writer gives for the same `CodecPolicy`, so a dynamic
  client and Python can send `Series` arguments and properties. See the `shrink_wrap` and `ww_self` changelogs.
- shrink_wrap: `RefVecBuilder<T>` (SW-61) writes a list in place, one element at a time, with the bytes of the same
  `RefVec::Slice`. **Breaking:** it replaces `RefVecU8Builder` (`RefVecBuilder::<u8>::write_bytes_with`); see
  `shrink_wrap/CHANGELOG.md`.
- shrink_wrap: tuple and unit structs in `#[derive_shrink_wrap]` (SW-59), the same bytes as the struct with its
  fields named, in every layout; see `shrink_wrap/CHANGELOG.md`.
- Docs: the "Features" page is rewritten for newcomers (DOC-9). It opens with what WireWeaver is, then goes
  area by area: a sentence on what the area is for, its features grouped Basic, Advanced, Nomicon, each a short line
  on what it gives you with a link to its docs page, and features that work only in part marked. Still generated:
  the lines are kept in `tests/features_page/entries.md`, joined with the status in `FEATURES.md`, and `just test`
  fails when a done or in-progress feature has no line there.
- Docs: reading levels for the rest of the site (DOC-8). Every page of API, Evolution, Standard library, Transport,
  Examples and Dev tools has a Basic, Advanced or Nomicon badge, and each section lists its Basic pages first.
  New entry pages: API "Getting started" (a first API end to end), a standard library overview grouped by family
  (I/O, device contract, data types, framework) and a transport overview (which transport for what). Long pages are
  split: streams (counted streams, credit sinks, stream protocol), traits (trait attachments), crate layers out of
  the evolution rules, the USB internals, the framer wire format, `ww_dfu` (A/B and one-slot scenarios,
  internals), `ww_can_bus` (reference), the CLI (command reference) and Python (streams, observing, offline). Stale
  facts fixed on the way (USB connect example, framer checksum scope, missing `ww` commands, the GUI tool not
  building), and the three broken anchors in `ww_i2c.md`.
- Docs: reading levels (DOC-7). Pages carry a Basic, Advanced or Nomicon badge, and the SerDes section is
  regrouped by level: a short Basic path (shrink_wrap, derive, built-in types) followed by Advanced pages (size
  assumptions, derive reference, special types, fixed and sparse layouts, showcase, use cases, C) and Nomicon pages
  (wire format internals, code size). The built-in types page is rewritten against the code. A "What works today"
  page is generated from `FEATURES.md` (`just features-page`), which is now the "Feature tracker", last in the nav.
- Motor controller demo (EX-11), `motor_demo` and `motor_demo_api` (code in the
  [motor_sim](https://github.com/vhrdtech/motor_sim) repo since 18 Oct 2026): a VESC-like FOC controller driving a
  simulated motor ([motor_sim](https://github.com/vhrdtech/motor_sim)), its 52 variables observed in three rate
  tiers through one trait level each, on simulated time faster or slower than real time, in-process or over UDP. The
  `motor_demo` CLI shows achieved rates, bytes against the budget, missed sends and the comparison with one
  `StreamData` per value; measured numbers in `docs/examples/motor_demo.md`.
- Sparse structs (DER-13): `#[derive_shrink_wrap(sparse)]` on a struct of `Option` fields writes only the present
  ones, as an `OptionAnyVec`, at slots given by declaration order or `#[slot = N]`; the base of the per trait level
  update type of observe requests (SRV-18). shrink_wrap/CHANGELOG.md, section Unreleased.
- Observed properties on the device (SRV-18): servers of APIs with `+observe` properties answer `Observe` requests
  and send one `PropertyUpdate` per trait level from the new `poll_properties`, within each level's budget, earliest
  deadline first, missed sends counted; the requests are validated and clamped as untrusted input. See the
  `wire_weaver_core`, `ww_stream` and `wire_weaver` changelogs, `docs/api/properties.md`.
- Observed properties on the host (CLT-28): generated clients have `observe(cfg)` per trait level with `+observe`
  properties and `observe_<name>(mode)` per property, typed settings, a latest-value cache, one device subscription
  per level shared by all its observers, sent again after a reconnect; together with SRV-18 this completes
  observe requests (API-38). See the `wire_weaver_client` and `wire_weaver_core` changelogs,
  `docs/api/properties.md#observing`.
- `wire_weaver_client`'s multi-request API is generalized (CLT-15): `MultiRead`/`MultiCall`/`MultiWrite` work for
  tuples of 2 to 8 resources at any depth (previously `MultiRead` only, 2-tuple, root level only), plus a new
  array-wide API (`read_array`/`call_array`/`write_array`) for the same resource across many indices
  (`Range`/`List`/`Mask32`), and a dynamic-client (`DynResource`) equivalent.
- Dynamic observe (TOOL-11): `ww_self` carries the `sparse` flag a dynamic decoder needs to read an
  `OptionAnyVec`-encoded struct (DER-13); `DynResource::observe()` decodes a trait level's `PropertyUpdate` from
  introspection alone, reusing CLT-28's event-loop routing and subscription sharing; `ww observe <path> [--rate MS]`
  prints each update's values, rate and link bytes/s; `wire_weaver_py`'s `Node.observe(cfg)` iterates the same
  updates as dicts. See the `shrink_wrap`, `ww_self`, `wire_weaver_core`, `wire_weaver_client`, `wire_weaver_cli`
  and `wire_weaver_py` changelogs, `tests/observe`, `docs/api/properties.md#observing`.
- Settings store for devices (STD-32): `ww_settings` keeps a struct of settings with defaults in NOR flash, as a
  record of the fields not at their default that every firmware version can read and write back without losing the
  others' fields, power-cut safe at every word written and byte erased; served through `value_on_changed`
  properties. See `ww_settings/ww_settings/CHANGELOG.md`, `docs/api/settings.md`.
- `ww settings dump` (TOOL-12): a host decoder of a `ww_settings::Store` flash dump, no device needed — pages,
  every item slot (valid, cut, garbage, erased) and the current record of every key, cross-checked against a real
  `Store` over the same bytes. See `ww_settings/CHANGELOG.md` (`dump` feature) and `wire_weaver_cli/CHANGELOG.md`.
- `examples/settings_api` + `examples/settings` (EX-15): two `value_on_changed` properties persisted through
  `ww_settings` on a simulated flash, over the real client/server codepath (`ww_device::Server` +
  `wire_weaver_client`'s `in_process` transport, a simulator use it explicitly supports). `tests/reboot.rs` sets
  both over a connected client, waits past their debounce, and rebuilds the device from the same flash image to
  check they survived. `UserSettings` (the `ww_settings::Settings` group) lives in `settings_api` so every
  implementation keeps the same record shape.
- `examples_mcu/nucleo_g0b1re`'s `settings` bin (EX-15): the same `SettingsDemo` API over RTT, backed by a real
  `ww_settings::Store` in the last 4 pages of bank 2 (`Bank2Region<Async>`, `memory.x` shrinks `FLASH` to keep
  code out of that range); `led_on_at_boot` also drives the board's user LED live. +21016 B flash, +1332 B RAM
  (`.bss`) over `ww_rtt` (release, `llvm-size`).
- `examples_mcu/nucleo_h743zi2`'s `settings` bin (EX-15): the same API over USB (same transport as `blinky`),
  backed by a real `ww_settings::Store` in the last 2 sectors of bank 2 (`memory.x` shrinks `FLASH` the same
  way). +23476 B flash, +2136 B RAM (`.bss`) over `blinky` (release, `llvm-size`). Both MCU bins are behind a new
  `settings` cargo feature (`dep:settings_api`, `dep:ww_settings`), checked by `just check-examples-mcu`.
- `shrink_wrap::ArrayString<N>` / `ArrayVec<T, N>` (SW-57): owned, no-alloc string/list types with the same wire
  bytes as `&str`/`String` and `Vec<T>`, for owned no-alloc fields (e.g. settings values, `value_on_changed` of a
  string/list property). shrink_wrap/CHANGELOG.md, section Unreleased.
- shrink_wrap: `SeriesStore` and series size bounds (SW-62), for batched streams (API-41): a device keeps a batch
  as a struct of arrays (`Timed<Ampere>` in 12 bytes per item where the items take 24), derived with `series`, by
  hand for `ww_numeric::NumericValue`; `Series::max_bytes(n)` bounds a batch before it is written. A `series` type
  nesting a type without a store needs `series(no_store)`; see `shrink_wrap/CHANGELOG.md`.
- ww_stream: the device side of batched streams (API-41), `ww_stream::batch`: a `Batcher` collects items in two
  struct-of-arrays stores shared by a producer (a control loop, an interrupt) and the event loop through one
  atomic word, no lock: a push copies the item and never encodes or waits, a batch is sealed on size, age or event
  budget, and the event loop encodes it once as a `Series` while the producer fills the other store; an `Outbox` for observed
  properties; batched reliable and counted streams. The `batched` API attribute, codegen and the host side are
  next; see `ww_stream/CHANGELOG.md`.
- Faster and smaller `Series<T>` writing on MCUs (SW-63), byte for byte the same output: about 6x fewer
  instructions per item on a Cortex-M3 (fixed codecs and `SMALLEST` alike), and compile-time codec policies
  (`series::DeltaPacked`, the `no_std` default of `ww_stream`'s batcher) that link only their own codecs: 15 KB of
  flash instead of 91 KB for a `Series<Timed<Ampere>>` encoder. `examples_mcu/qemu_icount` counts the instructions
  between the marker calls of the `mcu_qemu` benches and shows where they go (`--profile`, `--pcs`).
- Observing every sample (API-39): a `ro+observe+batched` property observed in `ObserveMode::Samples` sends every
  sample the device takes, each with its own time, as a compressed `Series<Timed<T>>` in its `Batched<T>` slot;
  generated O(1) `<Level>Sampler::sample(t, ..)` (also from an interrupt), batches encoded in `poll_properties`,
  typed and dynamic observers per sample, `ww observe --samples`, Python `recv_batch()`. Wire: API hashes of APIs
  with readable properties change. See the `wire_weaver_core`, `ww_client_server`, `ww_stream`,
  `wire_weaver_client`, `ww_self` changelogs and `docs/api/observing.md`.
- `ww_board_info` (STD-24): `RevisionSource::Provisional`, a provisional board record written in flash by a bench or
  developer; `ww info` shows it as "provisional record".
- Host clock sync onto one UTC timescale (STD-49, STD-50, TOOL-16): `ww_timebase` ranks a device's sources (sync
  line > host > holdover > free), gets the optional `host_sync` group (`steer`, `shared_now`), `SyncSource` and the
  followed source and error in `SyncStatus` / `time_map`. New crate `ww_clock_sync` fits each device's clock from
  min-RTT `now()` readings and steers it onto the host's wall clock, for any process holding a connection; tested
  with simulated drifting and jittery device clocks. `ww_indication`: devices with a shared clock align their
  animations to period boundaries of UTC, so they breathe in phase. `ww sync DEV...` keeps several devices steered
  and shows how well they follow.
- The rework guard (STD-101, TOOL-29): a firmware never runs a board with a rework it doesn't know. First thing in `main`, before any init, it reads the bench record and refuses to boot unless an allowance bound to its own image's build id covers the reworks: it blinks a shared code and reboots into the ROM bootloader. `ww_board_info::guard` decides (`boot_check`), `ww_board_info::image` carries the reworks an image knows and where the board's record is (the locator), `ww_board_info::record` reads and writes the record through a boot ROM. `ww dfu rp flash` / `ww dfu stm32 flash` check there before writing and store or clear the allowance there. Replaces "runs on its safe features". See `ww_stdlib/ww_board_info/CHANGELOG.md`, `ww_settings/ww_settings/CHANGELOG.md`, `ww_report/CHANGELOG.md`, `wire_weaver_cli/CHANGELOG.md`, `ww_stdlib/ww_firmware_info/CHANGELOG.md`.
- Flashing checks the board's reworks (TOOL-29): `ww dfu rp flash` and `ww dfu stm32 flash` reboot a running device into its boot ROM themselves, read its applied reworks there through the ROM, compare them with the ones the new image knows, ask before writing an image that lacks one (or take `--allow-unknown-reworks`), and store or clear the allowance there. The check is a library, `ww_report::rework_check`. See `wire_weaver_cli/CHANGELOG.md`, `ww_report/CHANGELOG.md`.
- `ww info` and `ww board rework allow|disallow` work on a board stuck in its boot ROM (TOOL-30), reading and writing the bench record and the allowance straight through PICOBOOT / DfuSe: the verdict a reboot would reach right now, and a way to fix it, without needing the board to boot first. See `ww_report/CHANGELOG.md`, `wire_weaver_cli/CHANGELOG.md`.
- Large messages (CLT-55): the message limit comes from `ClientConfig::max_message_len`, both sides keep to the smaller of the host's and the device's, an over-limit call fails at once with `Error::MessageTooBig` naming both numbers, `no_alloc = false` servers reply past their scratch buffer, and each session keeps the host's API and app version. No wire change. See `docs/api/large_messages.md` and the `wire_weaver_client/`, `ww_device/`, `wire_weaver/` and `wire_weaver_core/` CHANGELOGs.
- `CallContext` (SRV-48): who asked (peer, trace, deadline, connection, priority) in every server `Context` (`cx.call()`) and as the first argument of an API's local trait, whose errors and streams now live in `wire_weaver::call`, so an API crate's `local` feature needs no `wire_weaver_client`. See `wire_weaver/`, `wire_weaver_core/` and `wire_weaver_client/` CHANGELOGs.
- Observe left out of firmware that doesn't observe (SRV-54): server code writes each event in place instead of serializing a whole `Event`, and `RequestKind::Observe`'s body is decoded only where a server observes. A one-method server on a Cortex-M0+ went from 26.3 KB to 14.5 KB of flash at `opt-level = "z"`; the wire is unchanged. Breaking for Rust code building `RequestKind::Observe` by hand (`cfg: RefBox::new(&cfg)`). See `ww_stdlib/ww_client_server/CHANGELOG.md`, `wire_weaver_core/CHANGELOG.md`, `docs/articles/flash_budget.md`.
- Golden reply bytes of the dispatcher (TEST-31), guarding the flash-diet dispatcher rework (SRV-51, SRV-52,
  SRV-53): `tests/dispatch_golden_api` and `tests/dispatch_golden`, a corpus of 25 request/reply cases covering
  every resource kind, checked against both a sync and an async server and frozen like the wire-format conformance
  corpus. See `tests/dispatch_golden/corpus.json` and `docs/serdes/conformance.md`.
- Simulated UDP for tests (TR-21): `wire_weaver_client::in_process::udp_device`, the UDP framing without the kernel, so tests on tokio's paused clock drive the frame packing exactly. `tests/dfu_scenarios` runs 1S-APP-BULK and 2C-APP-BULK on it, and their transcripts no longer change with the machine's load. See `wire_weaver_client/CHANGELOG.md`, `ww_tap/CHANGELOG.md`.
- Simulated WebSocket for tests (TR-22): `wire_weaver_client::in_process::ws_device`, the `ws` transport over an in-memory pipe, so tests on tokio's paused clock decide the order of both ends' frames. `tests/dfu_scenarios` runs 1L-UPD-BULK and 2R-APP-STEP on it. See `wire_weaver_client/CHANGELOG.md`, `ww_tap/CHANGELOG.md`.
- A crash's call chain as `file:line` (CLT-59): `ww report` decodes the crash record's addresses with the ELF's DWARF, inlined frames included, and marks the panic site, so firmware built with `-Zlocation-detail=none` stays debuggable; `ww_report::crash` for other host tools. See `ww_report/CHANGELOG.md`.
- Flash attribution by inlined frames (TEST-32): `fw_budget --attribute ELF [--gen GENERATED.rs]` (`just flash-attribute ELF`) splits a firmware's bytes by the crate of the innermost frame, by generated dispatcher function and by shrink_wrap serdes impl, for when a flash total moves and the reason isn't obvious. A development tool, no crate changes.
- No-float firmware guard (TEST-33): `just flash-budget` builds a fixture calling every device-relevant `ww_si::Quantity` operation of today's API on two cores, two firmware profiles and four number-feature sets, and lists the f32, f64 and 128-bit helper symbols, the VFP instructions on thumbv7em and the named slow paths each build links, with bytes per crate. Firmware without floats must link none of them, one with `f32` no f64 (`--guard-strict` fails the run). Baseline recorded in FEATURES.md, red until STD-102 moves `ww_si` onto exact_units' integer kernel. A development tool, no crate changes.
- Smaller decoders for enums mixing unit variants and variants with fields (SW-71), the same bytes: `exact_units::Prefix` from 624 to 324 B on a Cortex-M0+ at `opt-level = "z"`. See `shrink_wrap/` CHANGELOG.
- The generated dispatcher of a `no_alloc` server keeps only decode, call and a shared reply path per resource (SRV-51): 86 B instead of 238 B per resource on a Cortex-M0+ at `opt-level = "z"`, same reply bytes. `just dispatch-budget` counts instructions per request (TEST-30). See `wire_weaver_core/` and `ww_client_server/` CHANGELOGs.
- The generated dispatcher writes errors where they happen instead of passing a `Result` up the levels (SRV-52): a further 316-600 B off the TEST-30 server, and 6-8 % fewer instructions per request at `opt-level = "z"` than before SRV-51. See `wire_weaver_core/` and `ww_client_server/` CHANGELOGs.
- `ww_codegen!(.., observe_samples = false)` (SRV-56): a firmware that takes no samples of its `+batched` properties links no batcher, outbox or `Series` encoder, with the same API and wire; `Samples` is refused with `ModeNotSupported`. wire_weaver_core, wire_weaver_derive, wire_weaver_cli changelogs.
- `ImageFacts` in the link's `DeviceInfo` (SRV-56): a firmware image says what it chose at build time, outside the API hash, and clients refuse `Samples` up front on an image that takes none. `LinkConfig::new` takes the generated `image_facts()`, a Rust break and no wire break. ww_version, ww_link, ww_device, wire_weaver_core, wire_weaver_client, ww_hub changelogs.
- shrink_wrap's bit writer and reader are no longer forced inline (SW-70): about 0.75 KB less flash in a firmware built with `opt-level = "z"`, task-side series encoding 5-22 % slower there; the `fast-io` feature (on with `std`) restores the old code, `optimize-speed` (Rust 1.101 or nightly) is faster than before. Lists of plain numbers share one encode and skip path. See `shrink_wrap/CHANGELOG.md`.
- docs: internal references removed
- wire_weaver_client / wire_weaver_cli / wire_weaver_py / ww_self: batched streams in the dynamic client and
  Python (API-41, piece 6 of our internal design notes on batched streams): `DynPositionedStream` and
  `DynStream` decode a batched stream's events into items with their own device time, no generated code involved
  (`ApiItemKind::StreamFn` gains `batch_item_ty`, the `Timed<T>` instance the device's wire item needs);
  `recv_batch` / `recv_batch_blocking` give whole batches on both. `ww stream <path> [--batches]` prints a plain,
  counted or reliable stream the same way `ww observe` prints property updates. Python's
  `PositionedStream.recv_batch()` / `Stream.recv_batch()` give a whole batch as numpy columns
  (`ww_self::SeriesColumn::from_items`, built from the items, not a re-read of the batch's bytes). See the
  `wire_weaver_client`, `wire_weaver_cli`, `wire_weaver_py` and `ww_self` changelogs.
- wire_weaver_client: one device-time rule: every time a device sends (stream heads, batch items,
  observe updates) comes unwrapped into a `U64` in its prefix through `ww_si::Unwrapper` (now usable without an
  anchor), whatever prefix and storage the device picks; heads of counted and reliable streams were not unwrapped
  before. See the `wire_weaver_client` and `ww_si` changelogs.
- ww_si: exact integer time arithmetic: `checked_add`, `checked_sub`, `checked_mul_int`,
  `wrapping_add`, `wrapping_sub` and `steps` on quantities of the same unit in integer storage; batched streams'
  generated `<name>_push_many(to, t0, dt, values)` stamps a block with `t0 + i * dt` through them instead of taking
  `(t, value)` pairs. See the `ww_si` and `wire_weaver_core` changelogs.
- `examples_mcu/mcu_qemu` (Cortex-M3, `lm3s6965evb`) and a new `examples_mcu/mcu_qemu_m4f` (Cortex-M4F,
  `mps2-an386`) gain a `Series<Timed<Ampere>>` encode benchmark (TEST-23, piece 4 of the batched-streams design):
  the motor demo's real recorded `i_a` signal, at n = 8/32/64 under `CodecPolicy::SMALLEST`,
  `fixed(delta,packed)` and `fixed(delta-of-delta,packed)`, one bin per codec set so `cargo size` /
  `llvm-size` measures each set's own flash. Flash: ~98.0 KB (M3) / ~75.7 KB (M4F) `.text`, within 70 B across
  codec sets (the trial-every-codec code for `SMALLEST` is a runtime branch, not a monomorphization axis, so it
  stays linked in regardless of which policy a bin uses); against a `ww_si`-free baseline bin (`qemu-bounded`,
  28.9 KB) linking `ww_si`'s `Series`/`NumericValue` codecs once costs about 69 KB. Instruction counts (semihosting
  `SYS_ELAPSED` measures host wall-clock time, not instructions, regardless of `-icount`; counted instead from a
  `qemu-system-arm -accel tcg,one-insn-per-tb=on -d exec,nochain` trace, bracketed by two marker functions): a
  fixed codec is 3.3x-3.9x cheaper than `SMALLEST` in CPU (not the ~10x first guessed), `fixed(delta,packed)` and
  `fixed(delta-of-delta,packed)` cost about the same. At the full FOC rate (21 properties x 25 kHz), even the
  fixed codecs need about 1 billion instructions/second on Cortex-M3, well past any M3/M4/M4F/M7 budget — full-rate,
  all-properties batched observe needs a property subset or a lower rate on real hardware, not just a cheaper
  codec. D4 (no_std default): `fixed(delta,packed)`, pending confirmation from DWT cycle counts on an
  STM32H725IG/M7 (follow-up on one of our dev PCs). See our internal design notes on batched streams for the numbers.
- `ww_recorder` (STD-34), an API to control a recorder (the SD card log store of repo `logring`, or any
  logger): `Recorder` with status, card facts, two-step format, recordings, markers, settings (flush thresholds) and
  counters, and a `Track[]` array with per-track enable, durability and counters. Docs page
  `docs/std_library/ww_recorder.md`; the first server is the logring's.
- `ww_block` (STD-39) and `ww_sd` (STD-40), the two generic card tiers behind `logring`. `ww_block::BlockDevice` reads,
  CRCs, erases and writes an SD card, eMMC or flash by block, writes only under a lease that stops the card's own user
  first, with an optional bulk credit sink and read stream. `ww_sd::SdCard` gives raw registers, an init report and
  single raw commands with response, status bits and timing; commands that can lock or damage a card are refused
  unless the firmware builds with `raw-sd-unrestricted`. Docs pages `docs/std_library/ww_block.md` and `ww_sd.md`.
- `just test --changed` runs only the workspace crates changed against main and their dependents (nextest's `rdeps()`); plain `just test` runs everything, as `just test-all` does.
- Wire versions apart from crate versions (EVO-24): an API root declares `#[ww_api_root(wire = "w2.3")]` (line 2, revision 3, always written with the `w`), the trait gets a `*_WIRE_VERSION` const and the bundle carries it, and `#[since = "w2.1"]` names the wire revision that added an item; a crate version in either place is refused with a hint. Every API root needs `wire = ..` now; link setup still decides on crate versions until EVO-25. See `ww_version/`, `ww_self/`, `wire_weaver_core/`, `wire_weaver_derive/`, `wire_weaver_client/`, `wire_weaver_evolution/`, `shrink_wrap/` and `wire_weaver_snapshots/` CHANGELOGs.
- The frozen hello on every medium (EVO-23): USB, UDP, RTT and WebSocket write and read it outside the framer, so a peer whose framer is of another generation is still understood; the hub preamble carries the client's generations and the hub serves by them. See the changelogs of `ww_link`, `ww_device`, `wire_weaver_client`, `ww_local_socket` and `ww_hub`.
- Wire versions of shared crates (EVO-26): a crate without an API root declares its wire version in `Cargo.toml` (`[package.metadata.wire_weaver] wire = "w1.2"`), bundles and snapshots carry it per crate, and `#[since]` in it names its revisions, compared with the device's wire version of that crate (`ww_board_info`'s `set_reworks` was refused under API roots at `w1.0`). Dependencies are compared by wire line where both sides declare one, so a Rust-only break of a `ww_stdlib` crate no longer breaks the APIs using it. Every `ww_stdlib` crate is at `w1.0`, `ww_board_info` at `w1.2`; snapshots saved again, signatures unchanged. See `ww_self/`, `wire_weaver_core/`, `wire_weaver_client/`, `wire_weaver_evolution/` and `ww_stdlib/*` CHANGELOGs.
- Link setup decides on the wire line, not the crate version (EVO-25): `DeviceInfo` and `LinkSetup` carry the API root's wire version, a device and a host of one API on the same line connect whatever their crate versions, another line is refused naming both; `LinkConfig::new` and `ClientConfig::client_version` take the wire version. See `ww_link/`, `ww_device/`, `wire_weaver_client/`, `wire_weaver_core/` and `ww_hub/` CHANGELOGs.
- Wire version in Cargo.toml (EVO-31): an API root crate declares its wire version like every other crate, `[package.metadata.wire_weaver] wire = "w2.3"` with a bare `#[ww_api_root]`; `#[ww_api_root(wire = ..)]` is kept for test crates (`publish = false`) and must agree with `Cargo.toml`. Every API root in the repository moved. See `wire_weaver_core/`, `wire_weaver_derive/` and `ww_hub_api/` CHANGELOGs.
- NaN-free floats in clients (STD-105): `ww`, Python and the dynamic client refuse NaN for a float `Fixed` unless its bound is `MaybeNan`, on writing and on reading; the walker, the evolution checker and the conformance corpus know `MaybeNan`. See `ww_self/`, `wire_weaver_core/`, `wire_weaver_evolution/`, `wire_weaver_client/`, `wire_weaver_py/`, `ww_si/` and `wire_weaver_snapshots/` CHANGELOGs.
- `exact_units` taken at db126d6 (NUM-19 nan-free-floats, NUM-22, NUM-23, NUM-24, NUM-28, PT-6, LVL-7): a float `Fixed` is never NaN unless its bound is `MaybeNan`, so a NaN that used to decode into one is refused; `Fixed::new` of a float doesn't compile (`try_new`, `bounded`). Breaking for `ww_si` users through its re-exports. See `ww_si/` CHANGELOG.
- USB vendor descriptor constants and the self-id-and-version byte encoding moved from `wire_weaver_usb_embassy` to `ww_link` (TR-23), so an embassy-free USB stack (`bedrock_usb`) can write the same bytes; `wire_weaver_usb_embassy`'s own output is unchanged. See `ww_link/CHANGELOG.md`, `mcu/wire_weaver_usb_embassy/CHANGELOG.md`.
- A host for several wire lines (EVO-28): one host driver bundles a generated client per wire line of an API and connects once to a device on any of them (`ClientConfig::speaks`, `client_line()`); codegen names an API crate taken under another dependency name by that name, and the checker reports a removed enum variant as breaking. Scripts reach every line too: Python makes quantities from text (`ww.Quantity("0.25 K")`) that convert exactly into each line's types, and has `dev.wire`. Bench `tests/thermo` with three lines, docs `evolution/multi_line_host.md`. See `wire_weaver_client/`, `wire_weaver_core/`, `wire_weaver_evolution/` and `wire_weaver_py/` CHANGELOGs.
- Several wire lines in one API crate (EVO-37): a `#[ww_api_root]` per module (`wire_v1`, `wire_v2`) with its wire version in `[package.metadata.wire_weaver.roots]`, the types the lines share in one module, `ww_codegen!(api::wire_v2::Thermo ..)`. Test `tests/multi_root`, docs `evolution/versions.md#several-lines-in-one-crate`. See `wire_weaver_core/` and `wire_weaver_derive/` CHANGELOGs.
- A host's write of an observed `get_set` property reaches its observers without the setter calling `mark_changed_<name>()` (SRV-57): the generated server marks it after `SetResult::Set`. See `wire_weaver_core/` CHANGELOG.
- Quantity specs in the model (exact_units UNIT-8, EVO-45, a wire change): ISO 80000's tree of quantities from `quantity!` lines, `Of<Q, U>` and units that name their quantity by id, read by the walker, carried in bundles and snapshots, compared by the evolution checker and the dynamic client. See the `ww_self`, `wire_weaver_core`, `wire_weaver_evolution`, `wire_weaver_snapshots` and `ww_si` CHANGELOGs.
- Snapshots per API root (EVO-38): `ww api save` on a crate with several wire lines saves a snapshot per root when it changed (`multi_root_api_0_1_0.wire_v2.Thermo@w2.1.ron`), each checked against that root's previous one, and warns about a root with no earlier snapshot. Docs `evolution/checker_tool.md#several-api-roots-in-one-crate`; the doc-comments row of `evolution/rules.md`'s bump table says what the compatible bump is for. See `wire_weaver_evolution/`, `wire_weaver_core/`, `wire_weaver_cli/` and `wire_weaver_snapshots/` CHANGELOGs.
- One client for a sub-trait the lines of a crate share (CLT-68): `ww_codegen!(ww_indication::Indication for IndicationClient, client = "sub_level")` once, and `sub_levels = [ww_indication::Indication => crate::IndicationClient]` on each line's client, which then returns it wherever it reaches the trait; reached by path, so the device is unchanged. A server whose API has one trait at two places compiles now. Test `tests/shared_sub_level`, docs `evolution/multi_line_host.md#shared-sub-traits`. See `wire_weaver_core/` and `wire_weaver_derive/` CHANGELOGs.
- `ww api scaffold --root <Trait>` (TOOL-32, `--name` kept as a hidden alias) picks the API root to scaffold by its module path in a crate with several roots (`--root wire_v2::Thermo`, EVO-37), and the printed `ww_codegen!` call and comments now name it the same way, so the output compiles. See `wire_weaver_core/` and `wire_weaver_cli/` CHANGELOGs.
- A device's hello and its own introspection bundle must agree on its wire version (CLT-61): a device reporting two
  different wire versions in the two places is refused before either is trusted, naming both. See `wire_weaver_client/` CHANGELOG.
- `WwClient::try_from_cmd` (CLT-62): the fallible form of `from_cmd`, so a facade of several wire lines (EVO-28) can say in its error why a line it has no client of got through link setup, rather than `unreachable!`. See `wire_weaver_client/CHANGELOG.md`.
- The checker per API root (EVO-39): `ww api check` and `ww api diff` of a crate with several wire lines check each root against its own latest snapshot, name a changed shared type with every line it changed on, ask the crate version of the root that needs the most, and treat a removed root as a breaking crate bump that `ww api save` records. One `CrateCache` serves every load of a check. Docs `evolution/checker_tool.md#checking-each-root`. See `wire_weaver_evolution/`, `wire_weaver_core/` and `wire_weaver_cli/` CHANGELOGs.
- A codec's spare codes in the model (EVO-49, exact_units at 4abc92b): `CodecDef::spare`, `MuLawSingleZero`, a spare code refused by every client and a `Niched` claiming it, new conformance cases. See `ww_self/`, `wire_weaver_core/`, `wire_weaver_client/`, `wire_weaver_py/` and `wire_weaver_snapshots/` CHANGELOGs.
- A `Point` reads as a `DynQuantity` / `ww.Quantity` shown exactly in its own origin, not its `Fixed`'s raw unit
  (CLT-65): a board's register that reads 0 at 25 °C shows `25.5 °C`, not `2500 cK`, computed through the offset
  and step as a ratio first (not cancelled in `f64`, which lost precision for almost every value); `dev.p.write
  (dev.p.read())` writes it back exactly, and `DynCount::to_value` writes a count a Rust caller already has back
  without building the device's struct type by hand. See `ww_self/`, `wire_weaver_client/` and `wire_weaver_py/`
  CHANGELOGs.
- A `validate` hook can report the refused value and its range (SW-76): `shrink_wrap::refused::Refused`, kept in the caller's slot by a reader made with `with_refusal_slot` and returned by `from_ww_bytes_explained` (`refused` feature, on with `std`), the first refusal of a read also in a latched struct; firmware pays nothing. See `shrink_wrap/CHANGELOG.md`.
- A shared crate cache that sees edits (EVO-50): `wire_weaver_core::CrateCache` is `Clone`, `Send` and `Sync` and keeps a load only while the files it read are unchanged, so `Check` holds one again (`Check::cache`) and a repeated load of an unchanged crate takes well under a millisecond. See `wire_weaver_core/` and `wire_weaver_evolution/` CHANGELOGs.
- An enum facade over the clients of several wire lines without boilerplate (CLT-64): `wire_weaver_client::facade!` takes the operations once and emits the enum, a `match` per operation and the line picking, a line writes only bodies. See `wire_weaver_client/CHANGELOG.md`.
- `#[moved_from]` (EVO-40): within a wire line a resource is its position, across a break its path or the place `#[moved_from(w2.1, Thermo::self_test)]` names; the checker verifies a move is the same resource and reports it as one, and only proposes a resource of the same name elsewhere. See `wire_weaver_evolution/CHANGELOG.md`, `wire_weaver_core/CHANGELOG.md`.
- API loads kept across proc-macro invocations (EVO-52): a crate with several `ww_codegen!` calls over one API reads it once per compile while its files are unchanged, also in rust-analyzer. See `wire_weaver_core/` CHANGELOG.
- The dispatcher's reply paths have one copy for every type instead of one per value type, and `MaxLen` one decoder per element type (SRV-55): Portwright's firmware 17.2 KB smaller, below its size before SRV-51; instructions per request within 1.5 %. See `ww_client_server/`, `shrink_wrap/` and `ww_device/` CHANGELOGs.
- Global trait paths without names in flash (SRV-53): a device with introspection carries no global trait lookup, the client resolves `GlobalFull` and `GlobalCompact` paths from the introspection data and sends the absolute path (on a `traits_only` connection after the device's `TraitNotFound`, fetching the data once); a device without introspection finds a `GlobalFull` trait by a 32-bit FNV-1a hash of crate and trait name in a const table, a collision is a compile error. `ww_codegen!(.., global_paths = "full" | "compact" | "none")` chooses otherwise. Servers with introspection are 120-156 B smaller on a Cortex-M0+, one more global-path trait without it 80 B instead of 120 B; Portwright's firmware 2,416 B smaller, portwright_template's 1,868 B. Breaking for `wire_weaver_core`'s `GenServerConfig` (a `global_paths` field) and for hosts with their own client talking to a device with introspection by global paths. See `ww_global/`, `ww_stdlib/ww_client_server/`, `wire_weaver_core/`, `wire_weaver_derive/` and `wire_weaver_client/` CHANGELOGs.
- Compressed introspection data as an option (INT-16): `ww_codegen!(.., introspect_compression = "lz4")` keeps a device's `WW_SELF_BYTES` as LZ4 blocks made at build time (no decoder on the device, no code cost), sent like a plain bundle; clients tell the formats apart by the first bytes (`WWz4` or `ww_self::MAGIC`), decompress on every path and refuse an unknown magic. API hashes and the cache stay those of the uncompressed bundle. rePort -4,312 B of flash, Portwright -920 B. See `ww_self/`, `wire_weaver_core/`, `wire_weaver_derive/`, `wire_weaver_client/` and `wire_weaver_cli/` CHANGELOGs, `docs/api/introspection.md`.
- shrink_wrap's reader and writer plumbing in less flash (SW-74): `latched()` stores only an error it clears, a size-prefixed value is read through one out-of-line split and written without a `Result` copied per type, `BufReader::new` / `BufWriter::new` are out of line unless shrink_wrap's `fast-io` feature is on. Portwright −3,984 B at `opt-level = "z"` and −18,176 B at `3`, rePort −6,360 B; same bytes on the wire. See `shrink_wrap/CHANGELOG.md`.

### Changed

- Run-time units by reference (STD-107, CLT-66, EVO-36, exact_units UNIT-7): an `AnyQuantity`'s `SIExpr` names a unit the API lists by its crate and marker (`Ref`), resolved through the API model by clients, `ww`, Python and saved captures; two crates' `Rpm`s stay apart. See `ww_stdlib/ww_si`, `ww_self`, `wire_weaver_client`, `wire_weaver_py`, `wire_weaver_cli` and `ww_stdlib/ww_adc` CHANGELOGs.
- Unit identity in the API model (STD-106, exact_units UNIT-7): a unit's definition is `exact_units`' `UnitDef` with its crate and marker name, scales and origins carry ids, and the walker refuses two markers of one crate named alike; `MarkerDef` folds its three unit variants into one (wire break of the model, EVO-35). See `ww_self/`, `wire_weaver_core/`, `wire_weaver_evolution/`, `wire_weaver_client/`, `ww_si/` and `wire_weaver_snapshots/` CHANGELOGs.
- `ww_si` conversions, comparisons and bounds on `exact_units`' integer kernel (STD-102): one `to_in::<T>(prefix, Rounding, Overflow)` and `rescaled` instead of five methods with a policy in each name, exact for every prefix, no float or 128-bit code on a device; `exact_units` by git without a `rev`, `Cargo.lock` pins 1819d9f (the kernel's `u32` fast path). See `ww_si/` and `ww_numeric/` CHANGELOGs.
- `ww bootsel` and `ww stm32dfu` moved under `ww dfu` as `ww dfu rp` and `ww dfu stm32`; the old names are gone. See `wire_weaver_cli/CHANGELOG.md`.
- `ww sync` on a terminal shows one live view from the start (who steers, the table, how far the devices converged) instead of log lines above a redrawn table, and stops on `q` too, says who steers the devices after it stops (the ww hub, or nobody: holdover), and shows the phase spread between devices without assuming LEDs. See `wire_weaver_cli/CHANGELOG.md`.
- Denser `ww` help: a subcommand shows only the global flags it uses (device selection, link tap), and its `--help` sums them up in one line per group instead of spreading them over ~60 lines; `-h` and `ww --help` keep them in full. See `wire_weaver_cli/CHANGELOG.md`.
- Credit sinks on the stream protocol (API-34): the same `Ack`, `Resend` and `Query` as reliable streams, positions in units the host names per item (one per value, the payload's bytes on a byte sink, `send_units`), grants in bytes, sessions named by the host in `StreamOpen` so a repeated or late open no longer resets a running session and a device that lost its session is reported (`StreamError::SinkSessionLost`). State machines in `ww_stream::sink` (`SinkCredit` on the device, `SinkTx` on the host), a read on a sink returns its `StreamStatus`. Wire-breaking: the old `Credit` / `CreditQuery` / `Resend` sideband, `CreditWrite` and `ww_client_server::credit` are gone, `ResendFrom` is `Resend`, and `StreamSideband`'s discriminants moved, so devices and hosts with reliable or counted streams or credit sinks are rebuilt together. See the CHANGELOGs of `ww_client_server`, `ww_stream`, `wire_weaver_core`, `wire_weaver_client` and `wire_weaver_py`.
- `ww` shows struct values with their name when the type is known (`Version { major: 0, .. }`), so a value printed
  by `ww introspect` or `ww observe` reads back as a Rust expression (TOOL-9).
- The motor controller demo (EX-11) moved out of `examples/` into the [motor_sim](https://github.com/vhrdtech/motor_sim)
  repo with its history (`cd motor_sim && cargo run -p motor_demo`, against a `../wire_weaver` checkout), so it
  can grow into a full simulator with a GUI without those dependencies in this workspace. Its docs page stays here
  (`docs/examples/motor_demo.md`); `motor_demo_api` and the `motor_sim` git dependency left `[workspace.dependencies]`.
  `tests/observe` gains what the demo's tests covered beyond it: two levels observed at once under their own budgets
  (one at the device's default), and values due together costing less in one update than one update each.
- shrink_wrap: a unit struct with `sized`, `final_structure`, `self_describing` or `fixed_layout` is a compile
  error (zero bits that could never change); the docs explain that a plain unit struct records its length inside a
  parent and can grow fields later.
- Docs: reading levels adjusted. `EitherAnyVec`, `OptionAnyVec`, `TailBytes` and `TailSize` are Nomicon on the
  Features page; counted and reliable streams, stream stores, credit sinks and trait attachments are Nomicon in the
  API section and on the Features page; in Introspection, moved flag bits are Advanced and bundles Nomicon; the
  standard library's buses (UART, CAN, I2C, SPI, 1-Wire) are all Basic.
- New logos for wire_weaver (a twisted pair with the wordmark, a W icon) and shrink_wrap (a heatshrink sleeve on
  the pair, a cross-section icon), light and dark, in `docs/assets/`; READMEs link them by absolute GitHub URL so the
  crates.io pages show them; the docs site uses them and the small W as favicon
- Docs site in the VHRD brand look: red accent instead of the stock blue, IBM Plex Sans and Mono with Plex Serif
  headings, text-coloured links that turn red on hover, the brand dark palette, the small W in the header
  (`docs/stylesheets/vhrd.css`, colours from vhrd_brand 0.5.0)
- Docs home page: the logo, one short description and the buttons; the separate serif "WireWeaver" title is
  hidden (kept for screen readers and search), the wordmark in the logo is the title. Favicon
  `wire_weaver_favicon.svg` turns its black wire graphite on a dark browser theme, so it no longer shows only the red
  wire
- Docs site: the mobile nav drawer's logo is the graphite-wire W on dark too, like the header (only the red wire
  showed)
- nextest timeouts are hang detectors (`.config/nextest.toml`): SLOW after 15 s, killed after 30 s instead of 3 s, so a loaded PC (load well above the core count) can't fail the gate with a test that passes on a quiet one; the per-test 15 s overrides are gone, the default covers them. `AGENTS.md` "Test time limits" says how speed is looked at instead.
- Docs: `std_library/exact_units.md`, `magnitude.md`, `points.md`, `rounding.md`, `indices.md`, `customary.md` and
  `units_in_the_model.md` keep only the WireWeaver side of `exact_units` (the API model, `ww`, Python, the dynamic
  client, the wire bytes) and link to the crate's own book, [exact.vhrd.tech](https://exact.vhrd.tech/), for the
  library itself (scales, bounds, aliases, points, indices, rounding, customary units); nothing moved out without a
  page there to land on. `FEATURES.md`, `AGENTS.md` and `features_today.md` (`just features-page`) point the same
  way; `evolution/units_by_meaning.md`'s two deep links to the old pages now go to the book.
- Measured constants stay symbols (exact_units NUM-10, EVO-43): μ₀ and G are exact symbols of a `Magnitude` in the model and on the wire, beside π, ln 2 and ln 10; a scale such as an oersted's is exact, and a client converts it only through a named set of values. The walker reads `mu0 e` and `g e`. **Breaking:** the wire form of `Magnitude` changes (two more symbol exponents, 16 prime slots), so the conformance goldens of magnitudes, offsets, SIExpr and model markers carry the change. See `wire_weaver_core/`, `wire_weaver_client/`, `wire_weaver_py/` and `wire_weaver_snapshots/` CHANGELOGs.
- `exact_units` taken at 1e22ed0 (NUM-10, PT-4): besides measured symbols, the time scales `TaiScale`, `PosixScale` and `DeviceMonotonic` with the epochs `NtpEpoch`, `TaiEpoch1958`, `GpsEpoch`, `PtpEpoch` and `DeviceBoot` reach `ww_si::..` and its snapshot; `UnixEpoch` moves off `UnitZero` onto `PosixScale`. The model keeps an origin's reference by name only for now (STD-108).
- The dimension's shape and a unit's names (exact_units UNIT-10 and IO-9, EVO-44): a `Dim` holds seven exponents in halves and any number of distinguished bases (rad, bit, neper, counted things, a crate's own `base` unit), and a unit's definition carries its ASCII form, long names, aliases, UCUM code and prefixes; the walker reads the new `unit!` lines, `MarkerDef::Base` names a unit that is a base, Python's `dim` gives halves as floats, the corpus and snapshots move. See `wire_weaver_core/`, `ww_self/`, `ww_si/`, `wire_weaver_client/`, `wire_weaver_py/`, `wire_weaver_evolution/` and `wire_weaver_snapshots/` CHANGELOGs.
- Systems of units in the model (EVO-47, exact_units UNIT-9): a dimension names its system (SI, Natural, Gaussian), the walker reads `[Gaussian: ..]` dimensions, `MarkerDef::System` carries a system's definition, `ww_si` re-exports the systems. A wire change of every `Dim`. See `wire_weaver_core`, `ww_self`, `ww_si`, `ww_adc` and `wire_weaver_snapshots` changelogs.
- References of origins in the model (STD-108, EVO-48, exact_units PT-4): an origin carries what its zero is measured from and how that zero is known (exact, at run time, a time scale), the walker reads `impl Reference`, the evolution checker says why two time scales don't convert. A wire change of every `OriginDef`. See `ww_self`, `wire_weaver_core`, `wire_weaver_evolution` and `ww_si` CHANGELOGs.
- Non-linear codes in the model and the clients (STD-109, exact_units LVL-6): `MarkerDef::Codec`, the walker reads `impl Codec`, `ww`, Python and the dynamic client read a G.711 μ-law byte as the sample it means and write by its exact code; conformance cases with each byte's decoded value. See `ww_self`, `wire_weaver_core`, `wire_weaver_client` and `wire_weaver_py` CHANGELOGs.
- `Finite` floats in the model and the clients (STD-104, exact_units NUM-20): ±∞ and NaN refused by `ww`, Python and the dynamic client for a `Finite` float, the evolution checker compares the bound. See `ww_self` and `wire_weaver_evolution` CHANGELOGs.

### Removed

- shrink_wrap / ww_self / wire_weaver_core / wire_weaver_client / wire_weaver_py / ww_logic_analyzer: the
  `Delta`, `DeltaOfDelta` and `XorFloat` sequence types (SW-31, SW-32); `Series<T>` covers them with the same codes
  plus automatic codec choice, and dynamic clients and Python now write it too. See the per-crate changelogs.

### Fixed

- `#[since]` items stay callable after a breaking bump of the API (`0.5.2` -> `0.6.0`): the host compares the device's version with the marker in full instead of only the patch (only the minor after 1.0), and the evolution checker warns about markers newer than the crate. See `wire_weaver_client/CHANGELOG.md`, `wire_weaver_evolution/CHANGELOG.md`.
- `derive_shrink_wrap` reads `#[cfg_attr(pred, default = ..)]` (and its other field and variant attributes) on fields and variants instead of dropping them without a word, with a compile error where `pred` doesn't hold (API-60). See `shrink_wrap/CHANGELOG.md`.
- `derive_shrink_wrap` keeps the attributes it doesn't read on fields and variants (`#[serde(..)]`, `#[cfg_attr(..)]`) on the generated type with the item's name, instead of dropping them with an "Unknown attribute" line. See `shrink_wrap/CHANGELOG.md`.
- `no_alloc = false` servers compile and work (API-21), the first piece of the ww hub (SRV-13): servers generated
  for `std` take and give owned types (`String`, `Vec<T>`, `FooOwned`) and send the same bytes as a `no_alloc`
  server, through shrink_wrap's new `BufWriter::ser_owned` / `write_owned` and `OwnedSer`; `ww api scaffold --alloc`
  matches. Docs page `transport/hub.md`.
- Host event loop: `disconnect().keep_streams()` no longer ends kept streams and sinks when the device closes the medium right after the `Disconnect` (rx took the transport error before tx's word to keep them). See `wire_weaver_client/CHANGELOG.md`.
- Observe (API-39): `ObserveState::reset()` drops the samples taken before it, which went to the next host observing in `Samples` mode with their old times. See the `wire_weaver_core` changelog.
- Reliable streams (API-47): a resend or a resume from inside a multi-unit event (a batch confirmed item by item)
  gets that event again whole and the host keeps only the units it doesn't have; `ResendFrom` no longer frees store
  data an explicit host hadn't confirmed; a late `ResendFrom` no longer stalls a backfill. **Breaking** for code
  matching `ww_stream::rx::Verdict::Accept` (new `skip`) and for custom `StreamStore`s (`read` returns the event
  that holds a position); see `ww_stream/CHANGELOG.md`.
- ww_device: RTT devices panicked on their first request since TR-12 (an embassy-time `Timer` polled with a no-op
  waker); the async server now polls with the task's own waker (TR-13).
- Observed properties short of budget (SRV-18) no longer send one value per update: a level holds until all its due
  properties fit or its bucket is full, and a property held back counts as missed only once it really falls behind;
  `PropertyUpdate.t` is a wrapping `u32` of microseconds (4 bytes less), unwrapped by the host. Found with the motor
  demo (EX-11). See the `ww_stream` and `wire_weaver_client` changelogs.
- Malformed multi requests from a host no longer panic a `multi_req = true` device (CLT-15): a `Range` or `Mask32`
  index, a path at the depth limit or a deferred method inside one are answered with errors. `MultiCall` and
  `MultiWrite` are dispatched as calls and writes (they ran as reads), each index answered on its own like in
  `MultiRead`.
- `exact_units` pinned by `rev` in the root `[workspace.dependencies]` (e89f64e, the commit `Cargo.lock` already had): a repo that takes wire_weaver by path (usb_io_fw, vb135_fdcan_iso_usb_fw, typec_dongle) resolved `exact_units` HEAD with its own lock file and broke on `ww_si` re-exports.
- The ww hub's `ClockSync::devices` could briefly list a device just closed (SRV-31): a steering task's publish, already in flight when the device closed, could resurrect the entry its close had just removed. See `ww_hub/CHANGELOG.md`.
- `ensure_running`'s wait for a freshly started hub to answer on its socket (CLT-39) was too tight for a loaded PC (2 s), failing `NotReady` although the hub was still starting up. See `wire_weaver_client/CHANGELOG.md`.

## [0.5.0] - 2026-10-15

Workspace version 0.5.0 since 30 Sep 2026, tagged 15 Oct 2026, not on crates.io yet. See the `## Unreleased` sections of
the per-crate changelogs for details and migration notes. Highlights since 0.4.0:

### Added

- Who connects (CLT-41): clients tell the device their program, user, host, pid and kind in link setup (`ww_link::ClientMeta`, wire-compatible appended field), with defaults found by the library and `ClientConfig::client_meta` to override; devices read it with `DeviceLink::peer_meta()`. See the per-crate changelogs of `ww_link`, `ww_device`, `wire_weaver_client` and `wire_weaver_py`.

- Observe requests (API-38): a host asks a trait level's properties to be sent on change, periodically or both,
  within a byte budget, and gets them as one `PropertyUpdate` event per level carrying any subset of them
  (`ww_client_server::observe`; the device and host sides follow as SRV-18 and CLT-28).
- `ww_stdlib` back in this repository (Feb 2026), grown to GPIO (low and high level), I2C, SPI, UART, ADC, PWM,
  1-Wire, timebase, counters, indication, board/firmware/user info, UID, DFU, logging, SI units, numeric values,
  date/time, versions and common errors.
- Runtime introspection: a device describes its own API (`ww_self` model, deduplicated trait arrays, API signature
  hash), the client caches API bundles locally and can decode any value dynamically; API snapshots of `ww_global` and
  `ww_stdlib` are embedded so devices don't have to send them (`wire_weaver_snapshots`).
- `Stream<T>` and `Sink<T>` in API traits, credit-based sinks, reliable streams, bounded queues.
- New transport stack: `ww_framer` (packs many small messages into one packet or splits a big one, fuzzed, recovers
  from lost frames), `ww_link` (link setup, device info, checksums), `ww_device` (sans-IO device side with an async
  and a blocking server) and `wire_weaver_client` (one host event loop generic over the transport: USB, RTT, WebSocket,
  UDP, in-process).
- `ww` CLI: device list, `api scaffold` for server handlers, `api tree`, introspection, API snapshots and an evolution
  diff between API versions, shell completions.
- Python client (`wire_weaver_py`) built on dynamic introspection.
- `shrink_wrap`: a C99 runtime with the same wire format, compressed time series (delta, delta-of-delta, XOR floats),
  `#[cfg]` on enum variants with stable discriminants, fixed-layout fast path, much smaller code size.
- `ww_dfu` firmware update API with end-to-end scenarios over simulated USB, UDP and WebSocket.
- Integration test crates per API feature under `tests/`, CI that fails on any warning, documentation site moved to
  Zensical, `FEATURES.md` roadmap with stable item IDs.

### Changed

- Server handlers return `RpcResult` / `GetResult` / `SetResult` and receive a request `Context` (sequence number,
  medium, event output for stream updates and deferred replies).
- Client methods all take `&self`; `Promise<T>` works as a future and in immediate-mode UIs.
- Request sequence numbers are variable length (`UVlq32`): 1 byte up to 127 instead of 2.

### Breaking

- Wire: the USB link was replaced by `ww_framer` / `ww_link`, and `ww_client_server` request and event sequence
  numbers changed from `u16` to `UVlq32`, so 0.4.0 devices and 0.5.0 hosts (or the other way round) don't talk to
  each other. Rebuild both sides.
- Rust API: server handler signatures changed with `Context` and the result types; the per-crate changelogs say what
  to change.

## [0.4.0] - 07 Jan 2026

The first crates.io release of `wire_weaver`, `wire_weaver_core`, `wire_weaver_derive`, `wire_weaver_usb_embassy`,
`ww_self`, `ww_global`, `ww_version`, `ww_numeric` and `ww_client_server`. `shrink_wrap` came first as a standalone
format: 0.1.0 on 21 Dec 2025, 0.1.1 and 0.1.2 on 07 Jan 2026. This section covers the work of 2025, after the
rewrite described in the next two sections.

### Added

- USB link (Jan-Feb 2025): frame builder with fragmented receive, management channel between host and device, link
  info and sender statistics, CRC, `nusb` on the host, embassy-usb class on the device, fuzzing; later automatic
  WinUSB on Windows, nusb 0.2 queues, loopback and speed tests.
- Methods with arguments and return types, `Option<T>`, `Result<T, E>`, constants, initial streams (Feb 2025).
- Properties with read/write, access modes and `property_model` (`get_set`, `value_on_changed`), deferred methods
  answered later by sequence number, request id 0 meaning "no reply" (Mar 2025).
- `use_async` flag, WebSocket and UDP hosts; the protocol (`ww_client_server`) and the GUI tool (`wire_weaver_tool`)
  merged into this repository (Mar 2025).
- `#[derive(ShrinkWrap)]` and `#[derive_shrink_wrap]`; `U1`..`U63`, `I2`..`I63`, `ww_repr` enums, external types,
  tuples and arrays, `RefBox`, `#[final_structure]` / `#[self_describing]` / `#[sized]` with const asserts,
  `#[default = ..]` on evolved fields, `#[owned]` types, `to_ww_bytes` / `from_ww_bytes` (Apr-Jun 2025).
- `#[ww_trait]` in separate files and crates, multiple API levels, `ww_impl!`, resource arrays of methods, properties,
  streams and traits, trait attachments on the client, global trait addressing through `ww_global` (Jun-Nov 2025).
- `ww_version` (`FullVersion`, `CompactVersion`, `full_version!()`), `ww_date_time`, `ww_si`, `ww_numeric`,
  `ww_can_bus`, `ww_dfu` (Jun 2025).
- Streams with a sideband channel, stream subscribe, blocking client, `connect_raw`, reserved resources, `ww` CLI,
  documentation site on GitHub Pages with API overview, evolution rules and addressing (Nov-Dec 2025).

### Changed

- `Nib16` replaced by `UNib32` (1 to 11 nibbles) as the variable length integer (May 2025).
- Client codegen reworked around `CommandSender`; only the high-level client is kept, generated recursively for traits
  (Jul-Aug 2025).
- `ProtocolInfo` replaced by `ww_version` types (Nov 2025).
- `shrink_wrap` and `ww_stdlib` split into their own repositories (Dec 2025); both came back in Feb 2026.

### Ideas that survived

- Every API crate's name and version is its global identity; `CompactVersion` ids are assigned once an API is
  published.
- Explicit trade-off per type between evolvability and size (`Unsized` by default, `final_structure`,
  `self_describing`, `sized`).

## wire_weaver birth - 09 May to Oct 2024

Version 0.4.0 in `Cargo.toml` from 09 May 2024 ("Prepare for rewrite from scratch"): the vhL language and its own
parser were dropped, API definitions became plain Rust parsed with `syn`, and the project got the name wire_weaver.

### Added

- Project structure: one core crate (AST, transform passes, codegen) and one proc-macro crate (10-13 May 2024).
- Embassy USB class and a proof of concept talking to a real USB device (Jun 2024), tested by streaming SD card data
  for integrity and speed; USB code moved into its own repositories for a while.
- `ShrinkWrap` derive for structs and enums, USB test class with interrupt endpoints (Jul 2024).
- AST refactor with `syn` conversion as one transform pass, multiple passes to resolve type dependencies, codegen from
  `build.rs` as an alternative to the macro, `Result<T, E>` with flags picked up automatically, doc comments collected
  (Jul 2024).
- `wire_weaver_api!` macro (01 Aug 2024): takes arguments, generates the API model and the server dispatcher, a proof
  of concept client, `client` / `server` flags, `defmt` and `tracing` features.
- Method arguments, `RefVec` of bytes (Aug 2024); `ww_repr` for `u4` enum discriminants, `PacketBuilder` (Oct 2024).

### Ideas that survived

- The API is a Rust trait, the server is code generated onto the user's struct, the transport stays separate.
- One definition produces both no_std device code and std host code.

## shrink_wrap - 15 May to Jul 2024

### Added

- `shrink_wrap` crate (15 May 2024): `BufWriter` / `BufReader` over a byte slice, no alloc, bit- and nibble-level
  writes.
- `Vlu16N` variable length numbers written forward and in reverse: sizes of unsized fields go to the end of the
  buffer, so data can be written in one pass without knowing its length up front.
- Structs (nested and unsized), enums with named and unnamed fields, `str` / `String`, `Vec` / `RefVec`, `#[default]`
  attribute, test suite (May-Jun 2024).

### Changed

- `Vlu16N` became `Nib16` (Jul 2024); enum discriminants count from zero.

### Ideas that survived

- Sizes written backwards from the end of the buffer, zero-copy borrowed types next to owned ones, sub-byte
  alignment: still the core of the `shrink_wrap` wire format.

## [0.3.0] vhL, part 3: client-server and Promise - Jan to Nov 2023

### Added

- `mvlb` codec (encode/decode) as a tokio codec, event filters with timeouts, filters dropped when a remote node goes
  offline, indexed resource paths (Jan 2023).
- TOML config for codegen, struct trait derives, `cli generate` into the configured directory (May 2023).
- WebSocket support with a sync WebSocket client (Jun 2023).
- `Promise` and `PromiseStream` helpers for clients, event handler registration, shared routes, client statistics,
  notifications on client connect/disconnect, warnings when a pending `Promise` is dropped (Jul-Nov 2023).

### Changed

- The xPI format refactored into a client-server model (Jun-Jul 2023): crates `wfd`, `wfs`, `rmvlb-codec`,
  `xpi-client-server`; request sequence numbers instead of node ids, subgroup handlers per server component.
- `vhl-stdlib-rust` renamed to `vhl-stdlib`, `-rust` suffixes dropped (20 Jun 2023).

### Ideas that survived

- `Promise<T>` for immediate-mode UIs, request sequence numbers, a client-server model instead of a node mesh.

## [0.3.0] vhL, part 2: xPI, vhl-stdlib and xwfd - May 2022 to Dec 2022

### Added

- xPI grammar (26 May 2022): resources, access by URI, indexing, calls; SI units and binary prefixes in the lexer.
- Parser rewrite (Jul 2022): enums, `autonum`, type aliases, attributes, functions, Pratt expression parsing, better
  errors.
- xPI parser done (Aug 2022): resource paths, generics, number bounds, trait impls, `+stream` and `observe` modifiers,
  `const` / `rw` / `ro` / `wo` access.
- `vhl-stdlib-rust` (its own repository, merged here on 19 Aug 2022): nibble and bit buffers, `Vlu4` variable length
  numbers, `Vlu4Vec` with in-place builders, xPI request/reply serialization without allocation.
- `xpi-rust` with the `xwfd` wire format and owned types (Sep 2022), `xpi-node` with TCP requests/replies, heartbeats,
  event filters and tracing (Oct 2022), a basic xPI TCP server example (Nov 2022).
- Codegen of a no_std call dispatcher for methods at any depth of the resource tree, rustfmt and colored output
  (Sep 2022).
- One common AST crate, a `Project` with multi-file error reports through `codespan-reporting`, AST transform passes
  such as resource arrays (Oct-Nov 2022).
- Wire formats documented (Apr 2022, updated Sep 2022).

### Changed

- Workspace moved to `vhl-core`, common dependencies into `[workspace.package]` (Nov 2022).

### Removed

- The old parser, after the new one covered it (Dec 2022).

### Ideas that survived

- Nibble-aligned, variable length encoding for small numbers and indices (today's `UNib32`).
- A no_std dispatcher generated from the API description, resource arrays, properties that can be observed, streams.
- Serialization straight into a caller-provided buffer, no allocation.

## [0.3.0] vhL, part 1: the language - 08 Nov 2021 to Jan 2022

### Added

- A new start on a `pest` grammar (Nov-Dec 2021): numbers, literals, expressions, structs, enums, attributes, doc
  comments; type names capitalized, identifiers lowercase.
- README describing the type system, serialization, API, UI, CLI and docs; a book directory (Nov 2021).
- AST parsing of enums, tuple fields and types (Dec 2021).
- `mtoken` and `mquote` (Jan 2022): a `quote!`-like macro for generating code in any language, first Rust codegen
  for enums and discrete numbers, a CLI crate. A Dart backend was tried and dropped.

### Changed

- `vhl-cli` renamed to `vhl`, the old parser moved aside as `parser_old` (08 Nov 2021).

### Ideas that survived

- Rust-like types with traits for examples, allowed values and validity checks, instead of YAML keys (sketched Dec
  2020).
- Register maps with ids, access modes, read side effects, value tables and resource arrays such as `/rxf{0..4}`
  (sketched May 2021).
- Typed configuration and status/frame streams with filters for bus devices, e.g. a CAN bridge (sketched Oct 2021).
- Number sets for sub-type numbers, e.g. CAN FD payload lengths `{0..=8, 12, ..., 64}` (sketched Feb 2024).

## [0.2.0] syn - 16 Aug 2020 to Sep 2020

### Changed

- Parsing switched from the hand-written `nom` lexer to `syn`; AST nodes for registers; `vhapi-cli` became
  `vhl-cli`.

### Added

- A register map with templated register arrays (`RXF{n}`) and bitfields, for a CAN controller.

### Ideas that survived

- Parsing API definitions with `syn`, which wire_weaver returned to in 2024.

## [0.1.0] vhapi - 24 Apr 2020 to May 2020

The first git commit (24 Apr 2020).

### Added

- AST, loader and types modules, resource name parsing (Apr 2020).
- A `nom`-based tokenizer with `TokenStream` / `TokenTree`, number, boolean, literal and resource declaration parsers
  (May 2020).
- `syntax.yaml`: a full type system (`iN` / `uN`, varint, strings, stream and future types), includes from git or a
  registry, features, interface / codec / protocol stacking (e.g. CRC-checked framing, multiplexing).
- A BMS chip register map with bitfields and value descriptions.

### Ideas that survived

- Arbitrary bit-width integers and variable length integers in the type system.
- Reusable API definitions pulled in from other packages (today: API crates and `ww_stdlib` on crates.io).
- Transport kept separate from the API, layers stacked on top of each other.

## AML: YAML API markup - Nov 2017 to 2019 (before git)

The first ancestor of WireWeaver: devices described in YAML, code generated from templates.

### Added

- A device described as a protocol over an interface (Nov 2017); sketches for a CAN gimbal motor driver (UAVCAN) and
  an LwM2M blinds controller over CoAP (UDP, Thread, UART).
- A hand-written C++ target for a USB RGB LED with a msgpack extension type and accessors (Nov 2017).
- `usbled.yaml` (Jan 2018): msgpack over Custom HID or over CRC-checked UART framing, Jinja generators for Qt
  (`Q_PROPERTY`) and bare-metal C++ headers.
- Versioned API checks (Nov 2018): the first compatibility idea, e.g. a property changing from `bool` to `u8` between
  two tagged versions.
- Interface and protocol data-flow blocks, property traits (persistent, observable, rate-limited, read-only), msgpack
  extension types, algebraic enums, IMU and LED strip examples (Feb 2019).
- BMS composition: a mini CoAP over CAN, BLE or UART, battery gauge and monitor chip register maps included as proxy
  resources (Mar 2019).
- Module APIs for a CNC/CAM application (geometry types, file manager over msgpack/WebSockets), a Qt header template
  with `NOTIFY` signals (Jun 2019), a motion API sketch over CoAP (Sep 2019).

### Ideas that survived

- One API description, code generated for both device and host sides.
- Properties with traits (observable, read-only, persistent): today's property models and access modes.
- Checking API versions for compatibility: today's evolution rules and checker.
- RPC over plain verbs instead of REST (Nov 2018).
- Register maps of other chips exposed through a device's API.
