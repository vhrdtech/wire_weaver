# Changelog

## Unreleased

### Fixes

- `take_exclusive` leaves the hub alone with `WW_HUB=off`, so a hub of another version fails nothing (SRV-32).
- `take_exclusive` claims the device a `ww list` key names, not a USB device (TOOL-50).
- `--serial` takes a `ww list` key; `Selection::client_config_for`, `hub_only_key`, `is_device_key` (TOOL-50).

### Breaking

- `--vid-pid`, `--usb-path` and `--probe VID:PID` read their values with `ww_usb_id`'s `UsbId` and `UsbPath`; a USB path's bus with whitespace, `-`, `@` or `:` is refused. Device keys of serial-less boards complete as `usb:<vid>:<pid>@<bus>-<ports>` (STD-139).
- `complete::serials` lists boot ROMs only through a registered `SerialSource` (ww_stdlib's `ww_std_cli` registers them) (CLT-21).

### Features

- `--can` completes the CAN buses of this PC; a value without a node lists them (TOOL-44).
- `Selection::can_bus`, `check_connectable`: `--can` takes a bare bus for `ww list`; connecting refuses it.
- `--can BUS:NODE`, `WW_CAN` and `ww.toml` `can` select a CAN node; `Selection::can`, `can_key`, `parse_can` (TR-6).
- `complete::SerialSource`: a command's crate registers more `-s` serial candidates with `inventory::submit!` (CLT-21).

### Documentation

- A README.

### Breaking

- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.

### Features

- `--websocket URL` (`WW_WEBSOCKET`, `websocket` in ww.toml) connects to a device over WebSocket; `Selection::websocket`, `Selection::list_hint` (CLT-85).
- New crate. `DeviceArgs`, `Selection`, `Setting`, `Source`, `Untrusted`, `escape`, the device completers (`complete`) and the plugin protocol helpers (`plugin::complete_if_requested`, `selection_env`, `connect`, `take_exclusive`), moved out of `wire_weaver_cli` (TOOL-40). No `ww_hub` in its dependency tree.
