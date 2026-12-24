---
level: advanced
---

# `ww info` { #ww-info }

`ww info` says what a device is: its firmware, board, ids, user label and last reset, through the
[device contract](../../std_library/device_contract.md) traits. The command uses [[global trait paths]], so it works
whatever the API and version of the device, and needs no ELF file.

```ww
$ ww info --serial 4B333720
API        usb_io_api@0.5.0 (wire w2.3)
Hello      framer=1 link=1 shrink_wrap=1 api_model=1
Firmware   b200_usb_io 0.5.0 (a1b2c3d-dirty, built 2026-10-03 18:20), release
Build id   28a4e144e867138da2cccccd14e3e6baa2c78fbc
Board      rePort rev B (strap 2), BOM std, serial RP-0042
Ids        chip e6613871235b1c2d (internal, primary)
Label      "bench 2" (kept over power cycles)
Last reset Panic, crash data 2 boots old, boot 3 since cleared, ran 2.5 s
```

The crate version in `API` is for display. The [`WireVersion`](../../std_library/ww_version.md), `wire w2.3`, is what
link setup and `#[since]` decide on, and a device without a [[wire version]] omits the `(wire ..)` part. `Hello` lists
the per-layer [[generations]] ([[framer]], link, [[ShrinkWrap|shrink_wrap]], API model) that this [[connection]] agreed
on ([the hello](../../advanced/link_sessions.md#the-hello)). A `USB board` line, such as `b135b`, follows
when the device's [USB strings](../../advanced/usb_inside.md#the-devices-identity-in-strings) name its board. A part
that the device does not implement says so, and the command still shows the rest. With `--format json`, each part is a `value`, `not_implemented` or `error`.

With the commands of the [[standard library]] linked into `ww`, `ww info` also reads a board that sits in its boot ROM, as
[`ww board`](../../std_library/cli_board.md#ww-info-in-the-boot-rom) describes.

```text title="ww info --help"
--8<-- "docs/generated/cli/info.txt"
```
