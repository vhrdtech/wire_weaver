---
level: advanced
---

# `ww config`, `ww elf`, `ww settings`, `ww udev`

These commands need no device. They work on files of the host, or print what the host needs.

## `ww config` { #ww-config }

`ww config` manages the [project config file](../../advanced/ww_toml.md), `ww.toml`:

```sh
ww config save --api blinky_api@^0.1 --serial 4B333720  # write flags into ww.toml (comments are kept)
ww config show                                         # resolved selection and where each setting comes from
ww config unset serial                                 # remove settings from ww.toml
```

`ww config save` writes into the `--config` file if you give one. Otherwise it writes into the `ww.toml` of the current
directory or its closest parent, or creates `ww.toml` in the current directory. It saves only flags from the command
line, never environment variables. A `WW_*` variable that a shell profile exports does not end up in project files.

```text title="ww config save --help"
--8<-- "docs/generated/cli/config_save.txt"
```

```text title="ww config show --help"
--8<-- "docs/generated/cli/config_show.txt"
```

```text title="ww config unset --help"
--8<-- "docs/generated/cli/config_unset.txt"
```

```text title="ww config --help"
--8<-- "docs/generated/cli/config.txt"
```

## `ww elf` { #ww-elf }

`ww elf` keeps the ELF directory, `~/.cache/ww/elf` or the ones in `WW_ELF_PATH`. There, `ww counters`, `ww report`
and `cnt` find firmware ELF files by [[build id]].

```sh
ww elf add usb_io_fw-0.5.0-elf.tar.zst   # every ELF of a release, stored as <build id>.elf
ww elf add target/release/usb_io_fw      # one ELF
ww elf id target/release/usb_io_fw       # its build id, and whether it is in the directory
```

The command lists a file without a build id as skipped. The [release
archive](../../std_library/device_contract.md#the-release-archive) says how to build such an archive.

```text title="ww elf add --help"
--8<-- "docs/generated/cli/elf_add.txt"
```

```text title="ww elf id --help"
--8<-- "docs/generated/cli/elf_id.txt"
```

```text title="ww elf --help"
--8<-- "docs/generated/cli/elf.txt"
```

## `ww settings` { #ww-settings }

`ww settings dump` decodes a flash dump of a `ww_settings::Store`. It needs no device, only the raw bytes of the store's
range of flash, read off the chip. They come from a `.bin` file or a dump of a [[debug probe]]. The word size and page
size are not in the dump, so you give them on the command line. Shell completion suggests the sizes that `Store` supports, with an
example chip for each.

```ww
$ ww settings dump settings.bin --word-size 8 --page-size 2048 --base 0x08078000
2 pages, word 8 bytes, page 2048 bytes, base 0x08078000
page 0 @ 0x08078000: page_seq 1
  0x08078010 +48     valid, stale key 0 seq 1 len 30
  ...
  0x080787f0 +16     erased
page 1 @ 0x08078800: page_seq 2 (current)
  0x08078810 +24     valid, stale key 1 seq 28 len 10
  ...
  0x08078b40 +48     valid, current key 0 seq 40 len 30
  0x08078b70 +24     valid, current key 1 seq 40 len 10
  0x08078b88 +1144   erased

current record per key:
  key 0 @ 0x08078b40 (page 1), seq 40, 30 bytes: 27272727...
  key 1 @ 0x08078b70 (page 1), seq 40, 10 bytes: d8d8d8d8...
```

The command shows every item slot, valid or not: `cut` is a write that a power loss interrupted, and `garbage` is
neither a valid item nor erased. It also shows the slots of a page whose header is itself invalid, although the `Store`
of a device never looks at them. The command checks the section `current record per key` against a real `Store` run
over the same bytes, so it is exactly what the device would read. A mismatch is a bug in the decoder, not a sign of a
bad dump, and the command reports it as an error. `--format json` gives the same information as JSON.

```text title="ww settings dump --help"
--8<-- "docs/generated/cli/settings_dump.txt"
```

```text title="ww settings --help"
--8<-- "docs/generated/cli/settings.txt"
```

## `ww udev` { #ww-udev }

`ww udev` is to print a udev rule that gives your user access to WireWeaver USB devices, on Linux only. Nobody has
written it yet (TOOL-37): the command stops with an error that says so. Until then,
write the rule by hand, as [USB](../../transport/usb.md) shows.

```text title="ww udev --help"
--8<-- "docs/generated/cli/udev.txt"
```
