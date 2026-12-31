---
level: advanced
---

# `ww hub` { #ww-hub }

`ww hub` looks at and steers the per-user [ww hub](../../advanced/hub_reaching.md#the-ww-hub-command): the process that
holds devices and serves every program. It also answers the question "who has my device?" for any device, with a [[hub]] or
without one.

```ww
$ ww hub status
ww hub 0.5.0 running
built with wire_weaver 0.5.0
pid        4711
exe        /home/me/.cargo/bin/ww
socket     /run/user/1000/ww/hub.sock
started by pw (pid 4690), up 12m 31s
clients    2 programs, 2 connections
devices    3 known, 1 open through the hub
idle exit  after 5m 00s without connections, counted from the last program leaving

KEY                             PRODUCT         STATE        CONNECTIONS
usb:c0de:cafe:18AC50C211FFB7C1  b200_usb_io     open (hub)   1
usb:c0de:cafe:204B319B5431      portwright      free         0
usb:c0de:cafe:344533413431      B135 USB-FDCAN  held by pw (pid 4690, direct)  0
```

While a hub runs, `ww list` asks it instead of USB. It shows the same columns plus `STATE` (`free`, `open (hub)`,
`held by <program> (pid ..)`), so a device that somebody holds shows up too. `--direct` enumerates USB anyway, as do the
[[device selection]] flags and `--all`.

`who` shows every device and who holds it. That is the hub, a `ww` program that uses it directly (from its lock file),
or on Linux any other program (from `/proc`). With a hub running, the programs that are connected to it follow.

[Lending a device](../../advanced/hub_claims.md#lending-to-another-program) hands it to a program that is not a
WireWeaver one, such as probe-rs or dfu-util:

```ww
$ ww hub lend 0B135A01 -- probe-rs reset --chip STM32H725
ww hub usb:c0de:cafe:0B135A01 lent to `probe-rs reset --chip STM32H725`, the hub opens it again after
...
ww hub usb:c0de:cafe:0B135A01 returned to the hub
```

The output has no colour when it is not a terminal or when `NO_COLOR` is set. Shell completion offers the subcommands,
the durations of `keep` and, for `who`, the keys of the plugged-in devices, each with its product and label as help
text.

```text title="ww hub --help"
--8<-- "docs/generated/cli/hub.txt"
```

## `serve`

```text title="ww hub serve --help"
--8<-- "docs/generated/cli/hub_serve.txt"
```

## `take`

```text title="ww hub take --help"
--8<-- "docs/generated/cli/hub_take.txt"
```

## `status`

```text title="ww hub status --help"
--8<-- "docs/generated/cli/hub_status.txt"
```

## `stop`

```text title="ww hub stop --help"
--8<-- "docs/generated/cli/hub_stop.txt"
```

## `replace`

`ww hub replace` hands the running hub over to this `ww`'s newer one, see
[Handover](../../advanced/hub_handover.md#handover-to-a-newer-hub).

```text title="ww hub replace --help"
--8<-- "docs/generated/cli/hub_replace.txt"
```

## `who`

```text title="ww hub who --help"
--8<-- "docs/generated/cli/hub_who.txt"
```

## `lend`

```text title="ww hub lend --help"
--8<-- "docs/generated/cli/hub_lend.txt"
```

## `armed` and `disarm` { #armed }

`ww hub armed` shows which program has armed which level through the hub, and when it last pinged. `ww hub disarm DEVICE
ID` stops that program there: the device writes the level's safe values. It asks first; `--yes` answers for a script.

```text title="ww hub armed --help"
--8<-- "docs/generated/cli/hub_armed.txt"
```

```text title="ww hub disarm --help"
--8<-- "docs/generated/cli/hub_disarm.txt"
```

## `holds` and `end-hold` { #holds }

`ww hub holds` shows which program holds which level through the hub, and since when. When a person wants a program out,
`ww hub end-hold DEVICE ID` ends its hold: the device takes the level to its safe state, as if the program were lost. It
asks first; `--yes` answers for a script. The program hears it at its next sign of life and may take the level again.

```text title="ww hub holds --help"
--8<-- "docs/generated/cli/hub_holds.txt"
```

```text title="ww hub end-hold --help"
--8<-- "docs/generated/cli/hub_end_hold.txt"
```

## `keep`

```text title="ww hub keep --help"
--8<-- "docs/generated/cli/hub_keep.txt"
```
