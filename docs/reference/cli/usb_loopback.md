---
level: advanced
---

# `ww usb-loopback` { #ww-usb-loopback }

`ww usb-loopback` checks the link to the selected device in three stages, each with a progress bar, and prints a summary
table:

1. `loopback` sends one message at a time to the device and back. It counts round trips per second, lost echoes (none
   within `--echo-timeout-ms`) and corrupted ones; each message carries data that checks itself.
2. `tx_speed` sends from the host to the device, which discards the messages. Every 32 messages, the host sends one
   that the device echoes, with at most 2 of them in flight. This keeps the host from running ahead of a slow device.
3. `rx_speed` sends from the device to the host: the device answers each [[request]] with 64 messages, with at most 2
   requests in flight. Gaps in their numbering are lost messages.

The [[link layer]] of the device answers (`DeviceLoopback` in [ww_link](../../advanced/link_layer.md)). The command
therefore works with any device, whatever its API, without downloading its [[introspection]] data. It exits with an
error when anything got lost or corrupted, or when the device stopped answering (3 timeouts in a row). The
numbers above are the defaults of the tuning options, which you can lower for a slow [[transport]] or a device with
small buffers.

Lost or corrupted packets usually come from the hardware rather than the software. Common causes are:

- a bad cable;
- a faulty USB hub, or a self-powered USB hub without its power supply;
- power problems on an externally powered device.

```text title="ww usb-loopback --help"
--8<-- "docs/generated/cli/usb_loopback.txt"
```
