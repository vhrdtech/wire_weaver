---
level: advanced
---

# USB in depth

[USB](../basic/usb.md) connects a host program to a board and shows the firmware that serves it. This page adds the
device filters in full, a driver that `usb_init()` doesn't name, your own VID and PID, and the limits.

USB is the primary [[transport]] for embedded devices: it is fast and always available on a dev board. WireWeaver
uses a vendor-specific interface with plain bulk or interrupt endpoints, so it needs **no drivers** on Windows, macOS
or Linux. The host side is [nusb](https://github.com/kevinmehall/nusb), a pure-Rust USB library, so
there is no libusb to ship either.

## Host side

USB is the default feature of `wire_weaver_client`. A generated [[client]] connects to the only device that matches its
default filter, or to the one picked with a config closure:

```rust
let blinky = Blinky::new().connect().await?;                       // default config of the driver crate
let blinky = Blinky::config(|c| c.usb_id(UsbId::new(0xc0de, 0xcafe)).serial_eq(serial)).connect().await?;
```

A filter selects devices by VID:PID (`usb_id`) or by physical port (`usb_path`, survives re-enumeration). Both take
the types of [`ww_usb_id`](../std_library/ww_usb_id.md), which `wire_weaver_client` re-exports; their text is
`c0de:cafe` and `003-1.2`, as `ww --vid-pid` and `--usb-path` take it. It can also
select by serial string, by the name a user gave the device (`user_label_eq`), by API (`implements_api`), or just "any
WireWeaver device" (`.usb()`). The host reads all of these from [[string descriptors|string descriptor]], so it doesn't have to
open a device to know what it is.

A generated client also looks at the API name. A device that reports another API never counts, even with the same
VID:PID. When several devices match, the connect fails with `Error::AmbiguousDeviceChoice`, which holds all of them.
The program can let its user choose one and connect again with `ClientConfig::only(&device)`. The crate
`ww_connect_cli` does that for a command line: it shows a list at a terminal, and elsewhere names the flag to use.

`ww list` shows every connected device with its API (install the CLI with
`cargo install --git https://github.com/vhrdtech/ww_tools ww`):

```text
$ ww list
LOCATION             PRODUCT               SERIAL                    API               HASH              LABEL
usb 003-1 c0de:cafe  Nucleo G0B1RE blinky  21002200175036344B333720  blinky_api@0.1.0  042c28cc0c9da99b  Nucleo on the desk
```

Filters can be combined: `--api blinky_api@^0.1` (name with an optional SemVer requirement), `--label <label>`,
`--product <substring>`, `--serial <substring>`, `--usb-path 003-1`, ... `--all` also lists devices without an API
id, and `--plain` prints one line per device for scripts. See [Choosing a device](../advanced/choosing_a_device.md) for all
filters, and [A project's `ww.toml`](../advanced/ww_toml.md) for keeping the selection. From code, `DeviceList` gives the same
list ([Every device in one list](../advanced/hub_sharing.md#every-device-in-one-list)), and
`wire_weaver_client::list_usb_devices()` the USB devices alone.

## Device side

`wire_weaver_usb_embassy` (in the `mcu/` workspace) puts the generated [[server]] on top of any
[embassy-usb](https://docs.rs/embassy-usb) driver. `usb_init()` returns the USB device to run and the server, each
runs in its own task:

```rust
const MAX_USB_PACKET_LEN: usize = 64; // 64 for Full Speed, 512 (Bulk) or 1024 (Interrupt) for High Speed
const MAX_MESSAGE_LEN: usize = 1024;  // longest WireWeaver message
static USB_BUFFERS: StaticCell<UsbBuffers<MAX_USB_PACKET_LEN, MAX_MESSAGE_LEN>> = StaticCell::new();

let driver = Driver::new(p.USB, Irqs, p.PA12, p.PA11);
let link_config = LinkConfig::new(
    blinky_api::BLINKY_API_FULL_GID,
    server_impl::api_hash(),
    server_impl::image_facts(),
    ww_client_server::COMPACT_VERSION,
);
let (usb, server) = usb_init(
    driver,
    USB_BUFFERS.init(UsbBuffers::default()),
    UsbTimings::fs_higher_speed(),
    link_config,
    server_impl::API_ID,
    |config| {
        config.product = Some("Nucleo G0B1RE blinky");
        config.serial_number = Some(embassy_stm32::uid::uid_hex());
    },
);
spawner.spawn(unwrap!(usb_task(usb)));            // usb.run().await
spawner.spawn(unwrap!(ww_server_task(server, state))); // server.run(&mut state).await
```

`examples_mcu/nucleo_g0b1re/src/bin/usb_blinky.rs` is the complete firmware, `examples/blinky` the host side.
`server.run()` is the whole [[event loop]]; to wait on other things next to it (UART data, timers), use
`server.wait()` / `server.handle()` in your own loop, see [link layer](../advanced/link_sessions.md#how-the-device-runs-a-session).

Some drivers have endpoint kinds that `usb_init()` doesn't name, such as embassy-stm32's double-buffered bulk
endpoints on USB v4 parts. Such a driver uses `usb_init_with_endpoints()` instead. It works like `usb_init()` and
takes a closure that allocates the endpoints of both directions.

VID:PID defaults to the shared test ID `0xc0de:0xcafe` seen above and can't be changed from the `config_mut`
closure (embassy-usb keeps `Config::vendor_id`/`product_id` crate-private). Pass your own assigned VID:PID with
`usb_init_with_ids()` / `usb_init_with_endpoints_with_ids()` instead, which take a `UsbId` argument right before the
closure (`TEST_USB_ID` is the default).

`UsbTimings` also sets the accumulation window in which the host and device collect messages into one packet
(1 ms for `fs_higher_speed()`). A [[request]] or reply waits for it at most, and an urgent one (`.urgent()` on the
host) not at all; see [latency and priority](../advanced/framer.md#latency).

## Supported MCUs

Any MCU with an `embassy-usb` driver. Tested on STM32G0B1 (Full Speed), STM32H743 (Full Speed), STM32H725 with a
ULPI PHY (High Speed, 480 Mbit/s) and RP2350, see the [firmware examples](../examples/examples.md).

## Limitations and notes

- Endpoint addresses (`0x01`/`0x81`) and interface `0` can't be changed yet.
- Isochronous endpoints are not supported (nor needed).
- On Linux, enumeration needs no udev rule, but opening the device needs read/write access to `/dev/bus/usb/...`.
  The usual setup is a rule that grants that access to your user.

More: [how USB works inside](../advanced/usb_inside.md) — device layout, identity strings, framing, transfer queues,
reconnection.

## See also

- [How USB works inside](../advanced/usb_inside.md)
- [ww_link](../advanced/link_layer.md) — session lifecycle, messages, the two-task design
- [Framer](../advanced/framer.md) — packing and splitting messages
- [Transport overview](overview.md)
