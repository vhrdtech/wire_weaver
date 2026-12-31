# ww_link changelog

## Unreleased

### Documentation

- A README and a comment on the `defmt` feature.

### Breaking

- `CanStats` gains `own_source`: frames another sender sent from the receiver's own node id (CBUS-27).
- `CanQueueState` has the field `is_error_passive`: a driver says whether its controller is, or `None` (TR-49).
- `CopySender::look` and `take_stuck` return a `Cancel`: nothing, all but the newest frames, or all (TR-49).
- `CanQueueState` has the field `unsent_at_off`: a CAN driver fills it, or sets it to `None` (TR-49).
- `CanReceiver::receive` takes the frame's data instead of its length, `RxCounts::check` a `FrameHash` (TR-57).

### Fixes

- `CopyMatcher` learns the blocks of a schedule from the bus and drops copies that a block held back (CBUS-23).
- A redundant bus that is back does not overtake frames that wait behind higher priorities on another bus (TR-49).
- `CopySender` takes back only frames that another bus sent, when that bus is out or lacks frames (TR-49).
- `CopySender` counts a frame as sent that went out right before its controller left the bus (TR-49).
- A new CAN frame with the count last heard is not dropped as a repeat unless its content is equal (TR-57).
- `CopyMatcher` pairs no frames 64 counts apart and passes no old frame when one bus's queue is far behind (TR-49).
- `CanReceiver` delivers a published stop also when its count repeats, as after a restart of the sender (TR-53).

### Features

- `payload::setup_brief`, `write_device_info` and `write_link_ready`: a device links less of the link setup (TR-28).
- `CanFilters::of_node` and `CanFilter::to_group`: a CAN controller takes only the frames to the groups of its node (CBUS-24).
- Filters change no message: old and new nodes still share a bus (CBUS-24).
- Known limit of `CanFilters::of_node`: a new frame is dropped as a repeat more often than with `CanFilter::MULTICAST` (CBUS-24).
- `CopySender::follow` and `take_stuck`: the steps of a look, for queues that are locked one at a time (TR-49).
- `CopyMatcher::is_ahead`, `take_beside`, `all_read` and `CopyFrame::rank`: read buses whose queues are far apart (TR-49).
- `CopySender::given_up`: the firmware dropped the frames that waited on a bus (CBUS-23).
- `CopySender::dropped` and `emptied`: a frame too old to send, dropped before or after it was queued (TR-54).
- `Majority`, a `PassRule` of `CopyMatcher`: passes a frame on once two of three copies are equal (TR-49).
- `CopyMatcher::restart` and `CopySender::restart`: go by another window after a change of the bit rate (TR-49).
- `CopyMatcher::find_copy`, `take_found` and `update_health`: a receiver searches once per frame (TR-49).
- `can::redundant`: finds the copies of frames sent on several CAN buses, and says when to take one back (TR-49).
- `CanReceiver::session_started` and `RxCounts::forget`: a new session forgets the frame counts of its sender (TR-6).
- `payload`: each kind's payload read and written by itself, so firmware links only the kinds it needs (CLT-14).
- `payload::DeviceBrief`: the fields of `DeviceInfo` a client in firmware needs, the others left unread (CLT-14).
- `UartFraming` and the frame lengths of a serial line, `UART_HOST_FRAME_LEN_MAX` and `UART_DEVICE_FRAME_LEN_MAX` (TR-7).
- `hello::uart`: the frozen hello of a serial line, one packet without the frame prefix (TR-7).
- `sender_of`: whether a host or a device sent a message, from its kind and payload (EVO-113).
- `can::may_overtake`: whether a one-frame urgent message may pass a split one of a lower priority (TR-35).
- `CanReceiver::with_groups` takes frames to groups; `Delivery` says the destination and priority (CBUS-3).
- `CanFilter`: the acceptance filters of a node for a CAN controller (CBUS-3).
- `AnonymousId`, `SourceId`, `CanReceiver::unaddressed`, `with_allocator`, `set_own` and `CanTransmitter::anonymous`: discovery addressing (CBUS-2).
- `TxCounts::starting_at` and `CanTransmitter::with_counts`: a host starts its counts at random (TR-6).
- `CanFdFraming`: CAN FD frames with the packed bit, in-band heads, several messages each, zero padding (TR-34).
- `CanForm` names a CAN framing's frame length and packed bit; `CanReceiver` and `CanTransmitter` take one (TR-34).
- `CanNodeId`, `RxCounts`, `TxCounts`, `CanReceiver`, `CanTransmitter` and `CanStats`: the bus link's counts and filtering on CAN (TR-6).
- `FramingRx` and `FramingRxOwned` take a sender key `K` and a slot count `N`, defaults `()` and 1 (TR-26).
- `Hello::role_of` reads a hello's role from its magic and role bytes alone (TR-28).
- `CanFraming` (classic CAN, one piece per frame, its head in the identifier) and the `CanId` identifier codec (TR-27).
- `OutOfBand<F>` names a framing's out-of-band head bits; `CONTROL_PRIORITY` and a `Priority` re-export (TR-27).
- Wire revision `w1.1`: the type `CanFraming` is added (TR-27).
- Wire revision `w1.2`: the type `CanFdFraming` is added (TR-34).
- Wire revision `w1.3`: the field `DeviceInfo::rx_frames` is added (TR-37).

### Breaking

- Wire line `w2.0`: a device sends data on Data2, `DevicePing` and `DeviceLoopback`; peers of generation 1 are refused (EVO-113).
- `Message::Disconnect` has `from`, the sender's `Role`, and `reason` (EVO-113).
- `DeviceInfo::rx_frames` is appended (EVO-110), wire-compatible: struct literals add it.
- `CanSender::source` is a `SourceId`; `CanReceiver::own` returns an `Option`; `CanTransmitter::own` is `source` (CBUS-2).
- Appended (SRV-47, EVO-84), wire-compatible: `DeviceInfo::request_context` (`#[default = false]`: the device reads request contexts and `Cancel`) and `LinkSetup::host_model_wire` (`#[default = None]`: the host's `ww_client_server` wire version, which error kinds it reads). Older bytes read as the defaults; encoding a `LinkSetup` without the field now writes its flag. Struct literals add the fields.
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- `LinkCrc32` is gone: `UdpChecksum` is `CrcChecksum<ww_framer::crc::Crc32IsoHdlc, true>`, the same bytes. `ww_link` no longer depends on `ww_block`; firmware picks the CRC table with `ww_crc`'s `table-*` features instead of `ww_block`'s `crc-table-*` (TR-31).
- The hello goes outside the framer (EVO-23): `Framing` gains `hello_frame(&Hello, &mut [u8; hello::HELLO_FRAME_MAX]) -> Option<usize>` and `find_hello(&[u8]) -> Option<Hello>` (defaults: None, the hello goes through the framer); `UsbFraming` and `UsbSeqFraming` write and find the frozen USB frame, without a frame prefix. `hello::usb::find(packet)` lost its prefix argument and reads the payload length from the head. Custom `Framing` impls compile unchanged.
- The hello frozen on UDP, RTT and WebSocket too (EVO-23): `hello::udp` (the head, the payload and a CRC-32, without the frame prefix), `hello::rtt` (the USB bytes, found anywhere in a stream: `find(stream, role)` answers the hello and where it lies), `hello::ws` (kind byte 4 and the payload), each with `frame` and `find`, and `hello::frame_head(len)`. `UdpFraming` writes and finds the UDP hello outside the framer.
- `hello::rtt::Scanner`: finds the peer's hello in a stream read in chunks, also split across two reads, before the framer sees it (EVO-23). It compares four positions at a time with the hello's first two bytes and keeps a read's end only when it may still start a hello: about 4 instructions per byte on a Cortex-M3, 1.8 KB of flash in an RTT firmware.
- Frozen hello (EVO-23): `Kind::GetDeviceInfo` / `Message::GetDeviceInfo { token }` became `Kind::Hello` / `Message::Hello(Hello)`, sent by both sides. Its payload is plain bytes at fixed positions (new `hello` module: `Hello`, `Role`, `Generations`, `Layer`, `Mismatch`, `HelloError`, `GENERATION`, `hello::usb::{HEAD, frame, find}`): magic `WW`, role, generation bytes of framer, link, shrink_wrap and API model, the token. `DeviceInfo` now follows the device's hello and only when every generation matches. Match `Message::Hello(hello)` and use `hello.token` where you matched `GetDeviceInfo { token }`; wire break, every device and host is rebuilt together.
- `DeviceInfo` has a new field `image_facts: ImageFacts` (SRV-56): code built with a struct literal adds it. The wire stays compatible both ways, it is appended with a default: an old device reads as making no special choice, an old host steps over it.

### Fixes

- `CopyMatcher` no longer drops new frames after a stall of over 35 minutes without timestamps (TR-49).
- `CopyMatcher` drops a frame that waited in a queue while a later one of its sender was passed on (TR-49).
- `Kind::Data1` and `Kind::Data2` are documented as reserved for a later use, not free for applications (a device drops them).

### Breaking

- Per-medium framing (TR-15), wire change of USB and UDP: `UsbChecksum` is `NopChecksum` (USB checks, retries and orders every packet; stale frames are told apart by the setup token), so split messages lose their CRC-16; `UdpChecksum` is `CrcChecksum<LinkCrc32, true>`, a CRC-32/ISO-HDLC on every message with the frame prefix and head folded in, and every datagram starts with `UdpPrefix` (`SeqPrefix`: frame counter and session epoch), so lost, duplicated, reordered and previous-session datagrams are told apart. Hosts and devices built before can't talk to ones built after. `ww_link` depends on `ww_block` for the CRC-32 (one implementation for links and blocks): `std` turns on its `crc-table-slice16`, firmware picks a table with `ww_block`'s `crc-table-*` features (bitwise without).
- Link setup token (TR-15): `Message::GetDeviceInfo { token }` and `Message::LinkReady { token }` carry a `u64` (LE payload, none from older peers = 0), `DeviceInfo::token` and `LinkSetup::token` are new fields (`#[default = 0]`, so older peers still decode). The host picks a random non-zero token per connection, the device echoes it and the host drops everything before the reply carrying it, so that an answer left from a previous session is never taken for the new one. Wire change: hosts and devices without the token can't connect to ones with it (they get `Disconnect(IncompatibleVersion)` / `IncompatibleLinkVersion`). Match `Message::GetDeviceInfo { .. }` / `Message::LinkReady { .. }` instead of the unit variants.

### Features

- `hello::GENERATION` is the line of the crate's wire version, declared in its `Cargo.toml` as `[package.metadata.wire_weaver] wire = "w1.0"` (EVO-71), still 1. `ww_link` has a snapshot (`api_snapshots/ww_link_0_5_0.ron`) checked by `tests/stdlib_evolution`, so a break of `DeviceInfo`, `LinkSetup` or `ClientMeta` asks for `w2.0`, and with it the hello's link generation 2.
- The wire version of the user API in link setup (EVO-25): `DeviceInfo::user_api_wire` and `LinkSetup::host_user_wire`, both `Option<WireVersion>`, appended with `#[default = None]` (wire-compatible both ways: an older peer reads as `None` and steps over the field). `WireVersion` is re-exported. **Rust-source break:** `DeviceInfo { .. }` and `LinkSetup { .. }` literals add the field.
- `ClientMeta` and `ClientKind` (CLT-41): who a client is (program, app version, label, kind, pid, user, host, purpose, instance id), carried in the new `LinkSetup::client_meta: Option<ClientMeta>` (`#[default = None]`, appended: wire-compatible both ways, older peers read it as absent / ignore it). **Rust-source break:** `LinkSetup { .. }` literals need `client_meta`.

- `Framing` (TR-15): a medium's framer configuration as one type (`Head`, `Checksum`, `Tail`, `Prefix`), with `FramingTx` / `FramingRx` (and `FramingTxOwned` / `FramingRxOwned` with `std`) for its framers; `UsbFraming`, `UdpFraming` and `UsbSeqFraming` (USB with a `SeqPrefix` frame counter, a diagnostic). `UsbPrefix` / `UdpPrefix` next to the checksum aliases, `LinkCrc32` (the CRC-32 of `ww_block`), `USB_INTERFACE_PROTOCOL` (0x37) / `USB_INTERFACE_PROTOCOL_SEQ` (0x38) and `UsbFramingProtocol`: a USB device tells the host its framing in its interface protocol.
- USB vendor descriptor constants (TR-23), moved out of `wire_weaver_usb_embassy` so an embassy-free USB stack (`bedrock_usb`) writes the same bytes: `CUSTOM_DESCRIPTOR_TYPE_VENDOR_SPECIFIC_SELF_ID_VERSION` / `_USER_CRATE` / `_USER_VERSION` (0x40-0x42), `USB_DEVICE_CLASS_GUID`, and `const fn`s `usb_self_id_version_descriptor` / `usb_version_descriptor` that encode their payloads (a 4-byte crate tag plus major.minor.patch, each saturated to `u8::MAX`). `wire_weaver_usb_embassy` uses them; its wire bytes are unchanged.
- Framer configuration for RTT: `RttHead`, `RttChecksum`, `RttTail` (`U2Head`, no checksum, no tail).
- Framer configuration for UDP: `UdpHead`, `UdpChecksum`, `UdpTail` (same as USB, one frame per datagram) and
  `UDP_MAX_DATAGRAM_LEN` (1452), the largest datagram a host sends.
- First version: sans-IO, `no_std` link layer — message kinds and their payloads carried over `ww_framer` frames.
- `Generations` implements `Display` (EVO-34): `framer=1 link=1 shrink_wrap=1 api_model=1`, for the hello generations a connection agreed on, shown by `ww info`, `ww tap` and the Python `dev.info`.

### Documentation

- Docs: product names written WireWeaver and ShrinkWrap in prose.
