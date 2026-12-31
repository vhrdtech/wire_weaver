## Unreleased

### Features

- `ww api scaffold --lock` prints a server with the lock of the device (CBUS-26).
- `ww list --can` and `ww bus watch` tell of other hosts on the bus and shared node ids (CBUS-27).
- `ww api scaffold --not-observed` prints a server that leaves `+observe` properties out (SRV-132).

### Fixes

- `ww` writes its log lines to stderr, not into the answer a script reads on stdout (SRV-13).
- `ww hub` commands no longer fail on a busy PC when `ww` itself takes long to start (SRV-13).
- `ww bus assign` tells why a board refuses, as `locked: press the button of the device` (CBUS-27).
- `ww hub` commands print no log lines before their answer; `-v` or `RUST_LOG` (any command) shows them.
- `ww hub stop` reports a hub restarted meanwhile; looking commands warn of an older hub (SRV-30).
- `ww` commands take every key `ww list` shows (`ipc:`, `usbsim:`, ..) as a device (TOOL-50).
- `ww call` of an item in a mount slot reaches the mounted API, not the device's own item with that id (TOOL-41).
- `ww hold` no longer logs how it connects into the output of the program it runs (SRV-118).
- `ww lifecycle show` says that a device without holds refuses what needs one (SRV-118).
- `ww lifecycle test` fails on failed writes a device only counts, and stops before one that describes no values (SRV-118).
- `ww bus watch` shows a node that joins right after the start; it could miss it on a busy PC (CBUS-10).
- `ww list --can` without `--roll-call` prints the start of the API hash in the byte order of `ww introspect`.
- Ctrl-C stops a command, closes its CAN buses and exits 130; a second Ctrl-C exits at once (TEST-48).
- `ww` closes the CAN buses a command opened, so a `ww_can` channel gets its configuration back (TR-40).
- `ww hub who` keys a USB device without a serial number by its port (`usb:<vid>:<pid>@<bus>-<ports>`), so two such boards show apart (STD-139).

### Breaking

- `ww hold` is gone: run the program with `ww arm LEVEL -- PROGRAM` (SRV-118).
- `ww hub holds` and `ww hub end-hold` are gone: use `ww hub armed` and `ww hub disarm` (SRV-118).
- `ww lifecycle show --json`: `last.failed` is a count; `failed_more`, `from_api` and `keeps_going` are gone (SRV-118).
- `cmd::guard` is `cmd::arm::arm_while` and `cmd::hub_holds` is `cmd::hub_armed` (SRV-118).
- `LevelView` has `arming` and `covered_by_arming`, `CheckView` has `checked`: code that builds them must set them (SRV-122).

### Features

- `ww hub replace` hands over to `ww`'s newer hub; refuses while a level is armed or held (SRV-30).
- A command whose mount slot got another module meanwhile says so in one line, and that nothing ran (SRV-129).
- `ww arm LEVEL -- PROGRAM` runs a program with a level armed, and disarms the level when it exits (SRV-122).
- `ww lifecycle show` and `test` work on levels that programs arm, and say what a device doesn't show (SRV-122).
- `ww lifecycle test` prints "not checked" for a declared value it can't work out, and never passes then (SRV-122).
- `ww hub armed` lists the armed levels, `ww hub disarm` stops a program on one after a yes (SRV-122).
- `ww api trait` prints the API crate of a connected device or a saved bundle; `--out` writes it (SRV-128).
- `ww call 'setpoint = "25 °C"'` writes a temperature or a timestamp as `ww` prints it (CLT-134).
- `ww bus schedule` draws a bus's cycle and compares each node's table and slot counts (CBUS-23).
- `ww bus budget` counts the schedule's publications without `--publish` (CBUS-23).
- `ww api scaffold --no-holds` prints a server of a firmware that takes no holds (SRV-118).
- `ww hub holds` lists held levels, `ww hub end-hold` ends one after asking (SRV-118).
- `ww hold` runs a program under a hold; `ww lifecycle test` proves a level's protection (SRV-118).
- `ww lifecycle show` prints what every level does and how its last hold ended (SRV-118).
- `ww api check` notes uncovered actuate items; `ww api diff` lists declaration changes (API-85).
- `ww list` and `ww info` show the board a USB device names, such as `b135b` (SRV-112).
- `ww api save` and `ww api keep-superseded` record the catch-alls of the definitions they keep (EVO-111).
- `ww bus` and `ww list --can` share a CAN bus with other programs through the hub when one runs (CBUS-22).
- `ww list` shows a board on USB and CAN once, with its CAN node in an `ALSO` column.
- `ww list --can --roll-call` shows a node's USB serial number, its unique id only without one.
- `ww bus watch --api DIR` tells which nodes stop publishing a role, since when, and when they resume (CBUS-10).
- `ww bus ls`, `watch`, `call` and `assign` show the nodes of a CAN bus, ask many at once and give node ids (CBUS-4).
- `ww bus ls` and `ww list --can` fail when the bus closes while they listen, after what they heard (CBUS-4).
- `ww bus budget` computes the load of a CAN bus at each bit rate from its bus API (CBUS-9).
- `ww bus decode` shows a CAN capture (`candump -L`) as Chorus messages with names and values (CBUS-8).
- `ww list --can` alone lists the CAN buses with the names to type, their state and bit rate (TOOL-44).
- Cargo features `socketcan` and `gs_usb`: `--can` opens SocketCAN interfaces and gs_usb adapters (TOOL-44).
- `ww list --can` warns of boards that are silent because another one uses their fixed node id (CBUS-17).
- `ww hub status` has a `SERIAL` column: a CAN node's unique id.
- `ww list --can BUS` lists a bus's nodes from heartbeats; `--roll-call` adds product, serial and firmware.
- Every command takes `--can BUS:NODE`; `ww sync --can` steers that node (TR-6).
- `ww api tree` shows `#[staged]` (API-66).
- `ww list` merges the hub's registry with directly found devices, with a `STATE` column and `via=`/`state=` in `--plain` (CLT-96).
- An `EnumSet<E>` value prints as a list of variant names, `[A, D]` (INT-27).
- A `char` value prints as a Rust literal, `'a'` (INT-26).
- `ww api tree` shows the root's common-error detail type with its variants (CLT-93).
- Values of `RawUnsized` print as hex (SRV-98).
- `ww api save` writes `api_snapshots/index.toml`; `ww api check` fails on an index not matching its directory (EVO-98).
- `complete::SerialSource` re-exported from `ww_plugin`: more `-s` candidates registered by command crates (CLT-21).
- `ww call` takes a key in a path, `flow[FlowKey { .. }].bytes`, as `ww stream` does (CLT-72).
- `ww api check` prints `settings:` lines for broken settings slots, and fails on them from w1 on (EVO-87).

### Documentation

- The help of every command is a golden file in `docs/generated/cli/`, included by the book's command pages (DOC-17).
- `ww api check --help` and `ww api line` messages link the book's new evolution pages (DOC-17).
- `ww udev --help` says the command is not implemented yet (TOOL-37); `ww api` describes what it works on.

### Breaking

- `ww api check` on w0 fails when the source differs from its version's saved snapshot; `ww api save` fixes it (EVO-41).
- `ww api save` on w0 saves a preliminary snapshot, replaced in place without a bump until w1.0 (EVO-41).
- `ww monitor`, `ww stats`, `ww capture` and `ww explain FILE` are removed, with `cmd::tap` and the `test-support` feature (TOOL-14).
- `CommandDef::own_tap`, `Run::tap` and `Run::stop` are removed; a command that wants a stop signal installs its own `util::StopSignal`.
- `ww capture` creates `FILE` under its name, with no `FILE.partial` or `FILE.lock`; a crash leaves it unclosed (FS-1).
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- `ww capture` errors read `creating a writer: FILE: locked by another writer`, step, file and kind once (ww_tape S2).
- `ww capture` writes ww_tape 880b4f7's layout: a capture ends with a close record, which a later append may follow (WRITE-7).
- `ww capture` writes ww_tape b3b6172's layout; `ww explain` and `ww stats --file` still read older captures' records.
- `ww capture` keeps `FILE.lock` beside the capture while writing: removed at the end on unix, left on Windows.
- `Program` has the field `hub: ww_hub::HubHost` (SRV-64): what the hub the binary hosts gets (its capture host); `HubHost::default()` for a hub that records nothing.
- The `ww` binary moved to vhrdtech/ww_tools: install it with `cargo install --git https://github.com/vhrdtech/ww_tools ww`; the root recipes `install`, `install-cli` and `deploy` are removed, and `cargo ww` runs the example `ww_generic` (generic commands only).
- The global `--monitor`, `--monitor-bytes`, `--monitor-bits` and `--capture` flags are removed; use `ww monitor` and `ww capture` (TOOL-14).
- `GlobalFlags::DeviceAndTap`, `DeviceUse::tap` and `DeviceUse::untapped` are removed: a command that connects shows `GlobalFlags::Device`.

### Features

- `ww call EXPR` calls a method, reads or writes a property from introspection data; `cmd::call::call` gives its text (TOOL-41).
- `cmd::introspect::render(device, IntrospectView)`: the text `ww introspect` prints, for a book's transcript or another program.
- `cmd::config::render(selection)`: the text `ww config show` prints, for a book's transcript.
- `cmd::api::check::render(path, CheckOptions)`: the text `ww api check` prints and its verdict, for a book's transcript.
- `cmd::api::diff::render(path, against)`: the text `ww api diff` prints, for a book's transcript (DOC-17).
- `cmd::api::scaffold::render(path, root, config, strict)`: the code `ww api scaffold` writes, for a book's transcript.
- Every device command reaches a WebSocket device with `ww --websocket ws://HOST:PORT/PATH` (CLT-85).
- `ww observe` and `ww stream` walk into mounted APIs: `hub.player.state`, `ext.cast.items` (CLT-84).
- `ww api tree` shows mount slots with their expected API crate (SRV-76).
- `ww info --effects` lists the items that change something, by effect; `ww api tree` shows `#[effect(..)]` (API-58).
- `ww api scaffold --receiver-model` (SRV-65): `&self` for shared items' handlers and the valid indices on their path.
- `ww hub status` says whether the hub records: `recording: yes` or `recording: no (built without eventfull)`; `ww hub serve` and a hub started from the binary get `Program::hub` (SRV-64).
- `device`, `untrusted`, the device `complete` functions and `plugin::{complete_if_requested, selection_env, connect, take_exclusive}` moved to the new crate `ww_plugin` (no `ww_hub`); they stay available at their old paths by re-export, so plugins compile unchanged (TOOL-40).
- `ww monitor` prints a decoder gap as records missing from the input (TR-14).
- A forward runs a registered command of its plugin's name in process (`registry::forward`), with the device flags typed before and after it; the completion uses that command (TOOL-39).
- `ww` embeds the API snapshots of every crate in its build's lock, and `ww api cache PATH...` / `ww api fetch CRATE VERSION` fill `~/.wire_weaver/snapshots/` (EVO-80).
- `ww` prints an opaque value with its crate, version and bytes, and names `ww api fetch` (EVO-80).

### Bug Fixes

- `cnt_core` comes by git from romixlab/cnt (0.5.3, `object` 0.40): one `object` version less in the graph.

- `ww capture` keeps the writer's error cause ("Caused by: ...") instead of flattening it into one line.
- `ww tap` and `ww capture` relays drop a closed link's tracks from their definitions; `link closed` is shown (STD-135).
- `ww --no-config PLUGIN` hands the plugin `WW_NO_CONFIG=true`, which its `--no-config` takes; `1` was refused (CLT-47).

### Breaking

- `ww tap` and `ww capture` use tape format 1, relaying the tap with `TapeWriter::relay_block`; earlier captures no longer read (STD-135).
- `cmd::tap::test_support`'s `tapped_session`, `replayed` and `replayed_view` take the snapshot resolver (EVO-80).
- `ww api tree -t` and `ww introspect -t` no longer mark `common errors` on types (STD-16): a common error is no type of the API, the `#[errors(..)]` lists show `CommonError(..)` entries.
- The `ww` binary is the crate `ww` in `ww_tools/ww` (TOOL-36): `cargo install --git .. ww`, `cargo build -p ww`; `wire_weaver_cli` is a library only.
- `ww api keep-superseded` resolves the definitions of other crates through `ww_snapshots::Resolver::global()` (EVO-80).
- `ww dfu status` talks `ww_dfu` on wire `w2.0` (EVO-65): it prints the running image's security counter next to its version and the security floor (was the version floor), and a device on the old `w1` line is no longer understood.
- `ww api save` refreshes the snapshot of the crate's current version when the source changed, instead of refusing without `--force` (EVO-12); `--force` now only saves a version not bumped enough since the previous version's snapshot. An older version's snapshot is never written. A released version's snapshot still never changes: bump the version first.
- `--elf` is one global flag now (TOOL-20): `ww counters --elf X` and `ww report --elf X` work as before, `--elf` also goes before the subcommand, and with `--rtt` it gives the RTT control block. `WW_ELF` and the `elf` key in `ww.toml` are for the control block only; `counters` and `report` still look up the ELF by build id unless `--elf` is on the command line.
- `ww dfu flash` is run by the `ww-chunky` plugin (chunky_mcu_updater's `ww_chunky`: `just install` there, or `cargo install --git https://github.com/romixlab/chunky_mcu_updater ww_chunky --locked`) and without it on PATH says so; the arguments, `-s`/`--serial` and the other selection options, the environment variables and the output are the same. `ww dfu reboot | status | confirm | revert` stay in `ww` (their `status` shows the flash layout as a number, `ww-chunky status` by chip name). This cuts the dependency of `wire_weaver_cli` on chunky_mcu_updater, which depended on wire_weaver by path: `cargo install --git https://github.com/vhrdtech/wire_weaver wire_weaver_cli --locked` works on a PC without sibling checkouts.

### Features

- `ww capture` stores `ww_tape`'s bundle next to the tap's, so a capture's definitions decode without `ww_tape` (STD-135).
- Commands register themselves (TOOL-36): `wire_weaver_cli::registry::CommandDef` with `inventory`, a crate linking the library adds commands, `ww info` and `ww sync` take extensions (`InfoExtension`, `SyncExtension`).
- `ww info --format json` on an STM32 bootloader that doesn't read its flash prints an object with `readable: false` (was a text line).

- `ww tap` shows a block whose coded body doesn't decode, its records lost (STD-129).
- `ww api` trees show a keyed array as `flow[] keyed by FlowKey`, its companion as `keyed flow_keys: flow by FlowKey` (API-67, EVO-78).
- `ww stream` and `ww observe` take an element of a keyed array by its key, `flow[FlowKey { .. }].packets` (CLT-72).
- `ww api scaffold` prints the handlers of a `keyed!` companion, `<array>_index_of` and `get_<array>_key` (SRV-62).
- `ww capture` files end with an index, a finish block with a BLAKE3 content hash and a tail (STD-122).
- `ww api refresh-pins CRATE [--snapshot FILE] [--accept-breaking] [--dry-run]` rewrites the pinned references of a crate's current snapshot to the source's, keeping its format, for a frozen fixture that follows its dependencies by path (EVO-70).
- `ww api check --strict` and `ww api scaffold --strict` (new flag on scaffold) refuse a `#[no_unit_hint]` with no reason or an empty one (TOOL-35), naming the item and the reasoned form to write instead (`#[no_unit_hint = "reason"]`, or `#[no_unit_hint(arg = "reason", ..)]` per method argument); `--require-current` alone does not (the documented `tests/evolution.rs` template uses it and external users aren't forced into writing a reason). `ww api scaffold`'s `load_with_hints` call now also takes the unreasoned silences.
- `ww api keep-superseded OLD.ron --current CUR.ron --into DIR` keeps the definitions an earlier snapshot of a crate version had and its current one no longer has (EVO-68, EVO-69), for a refresh in place made before `ww api save` kept them. `ww api check` prints a dependency's docs-only change as a `note:` line (EVO-69).
- `ww api save` keeps the definitions a refresh in place replaces in `api_snapshots/superseded/` and lists them (`kept the trait Indication it replaced in ..`), so snapshots and devices naming them by their old signature are still checked (EVO-68).
- `ww api check` across a wire break (EVO-40): resources matched by path and `#[moved_from]`, a move reported as one, `proposal:` lines for a resource added with the name of one removed elsewhere, and for a new line's root in a crate with several, the moves and proposals against the line before.
- `ww api line new` and `ww api line retire` (TOOL-33): start the next wire line of a crate with several API roots (copy the module, `pub mod`, `roots` entry at `w(N+1).0`), or remove one no device runs any more with its breaking crate bump (EVO-37). `retire` keeps the module behind a new Cargo feature `retired_<module>` (`#[cfg(feature = "retired_wire_v1")] pub mod wire_v1;`, feature `retired_wire_v1 = []` with a comment saying when and why that nothing enables); `--delete` removes the file instead, and refuses one git doesn't track or that has uncommitted changes, unless `--force`.
- w0, the design line (EVO-41): `ww api save` saves no snapshot of a crate or root on `w0.x` and says why, `ww api check` shows what differs from a snapshot as information with no bump asked, and both warn when such a crate can be published.
- `ww api check` and `ww api diff` of a crate with several API roots check each root against its own latest snapshot (EVO-39): one report per root under its name and wire version, then the removed roots, the shared types and traits that changed with the roots they changed on, and the crate version the largest root needs. `ww api save` records a removed root (`<root>: removed, recorded in ..`) and refuses it without a breaking crate bump.
- `ww api save` on a crate with several API roots (`[package.metadata.wire_weaver.roots]`, EVO-37) saves a snapshot per root, `api_snapshots/<crate>_<major>_<minor>_<patch>.<module path>.<Trait>@w<line>.<revision>.ron`, each checked against the root's previous one, prints a line per root, and warns when a root has no earlier snapshot while the crate has older ones (EVO-38).
- `ww api scaffold`'s `--name <Trait>` is now `--root <Trait>` (TOOL-32, `--name` still works as a hidden alias for scripts): the same meaning for a crate with one root, and it now takes a module path (`--root wire_v2::Thermo`) to pick a root in a crate with several (EVO-37).
- `ww tap`, `ww observe`, `ww stream` and `ww explain` show an `AnyQuantity` whose unit comes by reference (STD-107, CLT-66) with the unit the device's API model defines (`1500 rpm`), also from a capture file, which stores the model.
- `ww tap`'s session line shows the device's wire version once link is set up (EVO-34): `link set up (wire w2.3)`,
  decoded from the session's `DeviceInfo` bytes (`wire_weaver_client::tap::session_wire_version`).
- `ww api check` names both bumps a change needs (EVO-27): a `needs:` line under the header (`needs: wire w1.0 -> w1.1 or later (a new wire revision), crate 0.1.0 -> 0.2.0 or later (breaking position ...)`), and fails when the wire version is not bumped enough, goes back, is dropped, or is lower than a `#[since]`, saying what to declare and where. `ww api save` refuses the same without `--force`.
- `ww api check` labels a break of Rust code only `breaking (Rust only, the wire is compatible):` (EVO-22, `Rule::Signature`, an argument added or removed with the wire intact). `ww explain` shows the arguments of a method with a `#[flatten]` struct by its fields.
- `ww api scaffold --no-observe-samples` (SRV-56): writes `observe_samples = false` in the `ww_codegen!` call and an `ObserveState` without batches.
- `ww observe` says what a device refused (SRV-56). With `--samples` a refusal is an error naming the properties, where it used to wait for samples that never came; without, a `refused:` line per property. On an image that says it takes no samples (`ImageFacts`), `--samples` fails before asking.
- `ww api scaffold --introspect MODE` and `--introspect-compression lz4` (INT-16) put `introspect = ..` and `introspect_compression = ..` into the printed `ww_codegen!` call. `ww introspect`, `ww explain` and the other commands read compressed introspection data through the client; the "bytes sent" size stays that of the uncompressed bundle.
- `ww info` and `ww board rework allow|disallow` work on a board already sitting in its boot ROM (TOOL-30, STD-101), reading and writing the bench record and the allowance straight through PICOBOOT / DfuSe instead of over a WireWeaver connection. `ww info` reads the installed image's own table (build id, boards it lists) and the bench record, and prints the verdict a reboot would reach right now: `runs: every applied rework is known`, `runs: rework(s) 9 unknown to this image, allowed for it`, or `refuses to boot: unknown rework(s) 9 (blink code 1); flash a firmware that knows it, or ww board rework allow 9` (`--format json` too). `ww board rework allow N...` stores the allowance for the installed image's build id (refused without one, or without a bench record); the numbers must cover every rework the verdict calls unknown, covering more is fine, fewer is refused naming what is left out. `disallow` clears it. Both take `--dry-run`. `ww dfu rp flash --follow` / `ww dfu stm32 flash --follow` now tell an image that refused to boot (back in the ROM within about 12 s instead of as WireWeaver) from one that runs, and point at `ww info`. The `RomFlash` adapters moved into a shared `cmd::rom` all three commands use.
- `ww dfu rp flash` and `ww dfu stm32 flash` check the board's reworks before writing (TOOL-29, STD-101), with the chip in its boot ROM: given the serial of a running device (part of it is enough) they reboot it there themselves and wait for it (`--wait`, 10 s by default), so `ww dfu reboot` before is no longer needed; a device already there is checked as it is. Through the ROM (PICOBOOT read, DfuSe upload) they read the board's bench record and allowance where the image's table says, and the board's name from the table of the image in flash (`--board NAME` when no image names exactly one), compare with the reworks the image knows and ask when it lacks one, listing them with their titles when the flash started from a running firmware. `--allow-unknown-reworks N,..` stores the allowance for the image's build id without asking when the numbers are exactly the lacking ones (the store's own erases and writes replayed through the ROM, then read back); otherwise a stored allowance is cleared. `--yes` writes an image for another board, without a table or that refuses to boot without asking. An STM32 whose bootloader can't read its flash is written only with `--yes`.
- `ww api check` and `ww api save` warn, before anything else, when the crate directory has no
  `tests/evolution.rs` calling `wire_weaver_evolution::Check` (TOOL-31): `donguru_api` and
  `b135_api` had no such test and STD-98's wire break in them was found only by hand. Never affects the exit
  code, like the TOOL-22 hints; `docs/evolution/checker_tool.md#a-missing-test-warning-tool-31`.
- `ww board rework set N...` / `ww board rework clear N...` (TOOL-28): records a rework done on the bench through `BoardInfo::set_reworks` (STD-98), on any device serving it anywhere in its API. Comma-separated numbers, all of them or none; `--dry-run` passes `program = false` (nothing written, the would-be outcome printed). `UnknownRework` is shown with the numbers the firmware knows, read from `REWORKS`: `unknown rework 7: this firmware knows 1-5, 8; update firmware first`; `Conflict` and `ProductionRecord` print the device's own message.
- `ww api save --dep CRATE --snapshots-dir DIR`: saves the snapshot of a dependency of the crate given, from the source Cargo builds it from, into `DIR` instead of the crate's `api_snapshots/`; `just save-snapshots` saves `exact_units` (its own repository now) this way from `ww_si`.
- `exact_units` numbers in `ww` (CLT-54): `ww introspect` shows a `Fixed` with what its numbers are in and its bounds after the type (`Fixed<Second, Micro, u64, Unbounded> [µs]`, `Fixed<Second, Milli, u16, Range<1, 5000>> [ms, 1..=5000]`); `ww observe`, `ww stream`, `ww tap` and `ww explain` print `Fixed` values with their unit (`1730000000000000 µs`, `4 KiB`) and indices and sequence numbers with what they count (`#3 (Sample)`, `seq 41 (Frame)`); `ww explain` values (`'uptime = q!(5 ms)'`) take `q!(5 ms)` into a `Fixed` exactly (an error naming the type when it isn't whole in its scale, overflows its storage or leaves its bounds) and a plain number as the stored one.
- `ww api check` prints unit-suffix hints (TOOL-22) as `note: ..` lines after the verdict; `ww api scaffold` prints the same hints to stderr, next to the generated handler stubs. Neither affects the exit code.
- `ww api check --require-current` (EVO-12): fails without a snapshot of the crate's current version or when the source differs from it, and checks the bump from the previous version's snapshot to it, the same as `Check::require_current` in an API crate's test.
- `ww api check --strict` fails when the crate has no snapshot to compare with, naming the `ww api save` to run, instead of passing unchecked (EVO-11). Each breaking change is followed by the rule it breaks and its docs section, and a failed check says which version to put in `Cargo.toml`. `ww api check`, `diff` and `save` run on `wire_weaver_evolution`, the same checker an API crate runs from its own test.
- `--rtt` with a chip probe-rs doesn't know fails before touching the probe, naming the chips that start like it (`did you mean: STM32G0B1RE`).
- probe-rs's INFO lines (`Halting core 0...`) no longer show in `ww` output, its warnings do.
- `ww` reaches a device through a debug probe over RTT (TOOL-20, probe-rs through `wire_weaver_client`'s `rtt` feature, now enabled): `--rtt CHIP` (`WW_RTT`, `rtt` in `ww.toml`) connects every command (`info`, `counters`, `sync`, `pins`, `dfu reboot`, `settings`, `observe`, `report`, ...) through it instead of USB; `--probe SERIAL|VID:PID|VID:PID:SERIAL` picks one of several probes, `--elf ELF` takes the control block address from the firmware instead of scanning RAM, `--probe-speed-khz` sets the SWD clock. USB filters next to `--rtt` from the same or a stronger source are refused (they'd pick another device), from `ww.toml` under a `--rtt` flag they are left out and named; `--api` is checked on the device once connected; `--probe` or `--probe-speed-khz` without `--rtt` are an error. An `elf` path in `ww.toml` is relative to the file. `ww list --probes` (also `ww list` with `--rtt`) lists the probes and who holds each; `ww sync` syncs the device behind the probe (through the hub when one runs, key `rtt:<probe serial>:<chip>`), `ww dfu` takes it whole in the hub and reconnects through the probe after the reset. Shell completion offers probe-rs chip names from what is typed and the serials of connected probes. `docs/advanced/other_connections.md#through-a-debug-probe`.
- `ww pins tui [--board PRESET] [--at PATH] [--interval-ms N] [--gpio]` (TOOL-21): every point of a device live, laid out per connector of a board preset (a boardmap board description with its geometry JSON, or a small preset for ww alone), level and what was set on each pad, roles of the preset in colour, a detail line; keys to drive (`1` `0`), toggle (`t`), pull (`u` `d` `n`), weak drive (`w`), read (`r`), release all (`x`), pause (`p`), quit (`q`); every point released on quit, Ctrl+C, signals and errors. Devices without `PinDiag` (or with `--gpio`) are shown through their `ww_gpio` banks. `crossterm` is now a dependency on every platform, `ratatui` a new one.
- Plugins: `ww NAME ARGS..` runs `ww-NAME ARGS..` from PATH like cargo does, with the device selection given before NAME in the `WW_*` variables (`WW_NO_CONFIG` is new, for `--no-config`); the completion lists plugins and asks them for their words, but only a program that answered the probe `ww-NAME --ww-plugin` with `ww-plugin 1` (`plugin::complete_if_requested` does) is ever run with the typed words (CLT-47). `wire_weaver_cli` is a library as well: `wire_weaver_cli::plugin` (`DeviceArgs`, `Selection`, `take_exclusive`, `complete_if_requested`, `escape`) and the `device` / `complete` modules are the surface plugins use. `just check-clean-clone` builds `ww` from a fresh clone of HEAD.
- `ww dfu` holds every firmware update tool: its steps on a running device (`reboot`, `flash`, `status`, `confirm`, `revert`) and the chip boot ROMs as `ww dfu rp` (was `ww bootsel`) and `ww dfu stm32` (was `ww stm32dfu`), no longer at the root. The old names are gone (`unrecognized subcommand`); the firmware repos' recipes use the new ones. `DfuCommand` is now the group (`Device(DeviceDfu)`, `Rp`, `Stm32`).
- `ww sync` on a terminal is one live view from the start, with nothing printed above it: who steers the devices, the table, a status line (`2 of 3 within 2.00 ms, waiting for Donguru A1B2C3`, then `✓ all 3 within 2.00 ms for 4.1 s`), the phase spread and `q or Ctrl+C to stop`; the last view stays on screen after it stops. Into a pipe it prints lines as before.
- `ww sync`: `q` stops it like Ctrl+C (`util::QuitKey`: keys read without echo, the terminal restored after; termios through `rustix` on Unix, `crossterm` on Windows). It says who steers the devices: at the start when no ww hub runs (ww sync steers, nothing does after it), and at the end whether the hub keeps steering them or they go on in holdover. The LED wording is gone: the phase spread line reads `Phase: 704 µs apart across 3 devices (±700 µs)` without the share of a 3 s LED breath, and the help no longer says Klipper-style.
- Denser help: each subcommand shows only the global flags it uses: device selection and the link tap (`--monitor`, `--capture`) where it connects, device selection only for `list`, `sync`, `config`, `explain`, `monitor`, `stats`, `capture`, `bootsel`, `stm32dfu`, none for `api`, `elf`, `settings`, `hub`, `udev` (still accepted there, as before). A subcommand's `--help` sums them up in one line per group with a pointer to `-h` and `ww --help`, which keep their help: `ww info --help` is 25 lines instead of 95, `ww elf --help` 12 instead of 89.
- `just install` builds `ww` with the new `[profile.deploy]` and installs it through our internal release tool when it's on PATH (kept-releases stack, exactly one `ww`), else with `cargo install --locked --path wire_weaver_cli`; `just deploy` pulls main with `--ff-only`, refuses on local changes, installs and checks `ww --version` against main's commit. `just install-cli` is now an alias of `install`; it no longer copies with `install -D`.
- `ww api save` writes the SHA-256 of the snapshot's shrink_wrap bytes into the RON header (`// shrink_wrap sha256: ..`), which the build of `wire_weaver_snapshots` checks; a snapshot without it is saved again.
- Every `ww` command holding a device directly steers its clock onto UTC while it runs (CLT-46, `WW_CLOCK_SYNC=off`
  to leave it alone); `ww dfu reboot | flash | confirm | revert` pause it while they change the device, `ww sync`
  steers with its own sync as before. `ww` no longer depends on `ww_clock_sync` (it is in `wire_weaver_client`).
- `ww hub lend DEVICE -- CMD` (SRV-32): the hub closes the device, `CMD` runs with the terminal (Ctrl+C reaches it), the device is given back after; `ww` exits with `CMD`'s code. Without a hub `CMD` just runs.
- `ww dfu reboot | flash | confirm | revert` take the device whole while a ww hub serves it to other programs too (SRV-32): their calls and writes are refused naming `ww dfu`, and `flash` keeps it across the reset into the trial. All of a `ww` run's connections share one `ClientMeta`.
- `ww sync` with a ww hub running shows the hub's clock steering (SRV-31) from its `sync().stats()` stream and opens each device through the hub, never steering itself; without a hub (or `WW_HUB=off`) it steers directly as before. New STEERED BY column (program, pid, host of the steerer the device follows) and a note naming a second steerer the device only notes. Direct steering starts from the per-device rate cache (`ww_clock_sync::RateCache`).
- `ww sync` shows how far each device is and when it got there (TOOL-16): per device the state (`acquiring` until
  it is within its lock tolerance, then `locked`), the residual against the host's UTC with ± half the check's
  round trip, the device's error bound, rate, the offset still to slew and the round trip; a line when a device
  converges (locked and its residual within `--within-us`, default 2000) or falls out, and `all N within X after
  N s` with the LED phase spread; the LED phase spread under the table. Steers ten times a second until a device is
  locked. On a terminal a live table, into a pipe only those lines (no colour) and the table at the end.
- `ww` reaches devices through the ww hub when it holds them or after repeated calls (CLT-39, `WW_HUB=off` to always open directly), starts the hub by itself, answers `ww --hub-version`, and `ww hub take DEVICE` (a key or a serial number) has the hub open a device and keep it.
- `ww hub status | stop | who | keep` (TOOL-17): the running hub's version, process, who started it, uptime, programs, devices and idle timers (exit code 1 when none runs); stop it; who holds each device (the hub, a ww program from its lock file, on Linux any other program from `/proc`; works without a hub); keep it up for a bench (`30m`, `2h`, `forever`, `off`). Completion gives the `keep` durations and, for `who`, device keys, each with a help text; colour is off without a TTY or with `NO_COLOR`. `lend` waits for SRV-32.
- `ww list` asks a running hub for the device list (the same columns plus `STATE`, so held devices show up); `--direct` enumerates USB anyway, as do `--all` and device selection flags. It no longer prints the client library's connection log lines.
- `ww hub serve` runs the per-user hub in the foreground (SRV-28), and `ww` can be started as the hub by a client (`WW_HUB_SERVE`, `ww_hub::main_if_hub`). The hub runs on a thread and runtime of its own (one thread, see `ww_hub::run_blocking`).

### Fixes

- `ww introspect` and `ww api tree` show a unitless `Fixed` as `[1..=16]`, not `[, 1..=16]`.
- `crossterm` is a dependency on Windows only, where `util::QuitKey` reads with it.
- `ww udev` ends with an error saying it is not implemented yet (TOOL-37), not a panic.

- `ww api save` and `ww api line` name `docs/evolution/versions.md` for the design line and several lines in one crate, where the rewritten Evolution chapter has them.
- `ww introspect` reads the dynamic client's `ResourceIndex` paths (STD-115); its output is unchanged.
- `ww dfu rp flash --follow` waits (at most 5 s) for the BOOTSEL device to leave the bus before judging, so it no longer reports "it refused to boot (blink code 1)" after a good flash.
- `ww api tree` shows types as `ww introspect` does, generic instances made concrete: a `Fixed` there has its unit and bounds after it too (`[ms, 1..=5000]`, CLT-54).
- `ww pins test --plan FILE --watch POINTS` tests the plan's points next to the watched ones; it tested only the watched points, the plan's were dropped (TOOL-15). `--watch` without a plan and without points still only reads.
- `ww hub stop` closes its own connection after asking the hub to stop: the hub waited up to 500 ms for it before letting go of `hub.lock` (0.5 s down to 0.1 s). Every `ww hub` command is about ten times quicker with the client fixes (TOOL-17).
- `ww api scaffold` of a root in a crate with several roots (EVO-37) prints a `ww_codegen!` call naming it by a bare trait name, which doesn't compile when the crate has more than one trait of that name: it now names the root by its module path, as `--root` took it (TOOL-32).
- `ww hub status` and `ww list` show a device lent with `ww hub lend` as `lent by <program> (pid N): <purpose>`, not as free (SRV-32).
- Strings a device, or another program through the hub, hands over (USB product/manufacturer/serial, introspection
  docs and resource/type names, `UserStr` text, pin names, holder program/label/user/host) are escaped before
  printing (TOOL-19): a C0/C1 control character, DEL or a Unicode bidi override/isolate shows as a visible
  `\u{..}` escape instead of reaching the terminal as is, so a device can no longer move the cursor, start a colour
  or title-change escape sequence, or make a line read back out of order. New `wire_weaver_cli::untrusted` module
  (`Untrusted`, `escape`); `--json` output is unaffected.
- `ww api scaffold --alloc` prints handlers with owned types (`Vec`, `String`, `..Owned`) for return values, property values and errors, sink items and stream function results, as a `no_alloc = false` server calls them (API-21); it printed borrowed return types, which did not compile.
- `ww stm32dfu flash --wait` retries opening the bootloader for 3 s, as `--follow` does: right after it enumerates, udev may not have set its permissions yet ("opening device: permission denied", seen once in three updates of a B135 rev B) (CLT-34).
- `ww stm32dfu info` shows the ROM's version from its version byte (was `0x00 (V0.0)`, the first byte of "get commands"); `ww stm32dfu flash` notes "unplug and replug the board when you can" only for the ROMs that lock PWR_CR3 (V9.1, V9.2 on STM32H72x/73x, AN2606 Table 134; it said "power-cycle" for every V9.x, V9.3 too) and with `--follow` waits 120 s for the board then (CLT-34). Checked on a B135 rev B (H725, V9.3).
- Live `--monitor` / `ww monitor` never named paths (`Request Observe [2]`) while the same traffic from a `--capture` file did: the device's API reached the capture's describe blocks only with the next data block, after the messages that needed it, and was written in its resolved form (which a decoder could not always read). It is handed over at once, as the device sent it, and live and file print the same text (TOOL-14).
- SIGINT and SIGTERM (a `timeout`) end a command with `--capture`, and `ww monitor` / `ww capture` / `ww stats`, with the capture file synced and renamed, not left as `FILE.partial` (TOOL-14).
- `ww explain PATH/TO/FILE.wwtape` of a file that does not exist is an error naming it, not a connect to a device.

### Breaking

- The package is renamed from `ww` to `wire_weaver_cli` (the `ww` name on crates.io belongs to an unrelated crate), the
  binary is still `ww`. Install with `cargo install --git https://github.com/vhrdtech/wire_weaver wire_weaver_cli`.
- Versioned together with the other `wire_weaver_*` crates (0.5.0).

### Features

- `ww api tree` shows `#[claim(..)]` (also when it comes from the trait), `#[shares(..)]` and `#[label(..)]` in front of an item (SRV-34).
- `ww sync [DEVICE...]` (TOOL-16): keeps several devices' clocks on the host's UTC with `ww_clock_sync` (each read a
  few times a second, fitted, steered once a second) and shows a live table per device: state, followed source,
  rate, round trip and the residual offset measured with `Clock::shared_now`. Devices by serial or label parts, or
  every device the selection matches; `--mode` writes the `ww_indication` mode on all, `--duration`, `--poll-ms`,
  `--steer-ms`. Shell completion offers serials and labels of connected devices.

- `ww dfu flash` updates a chunky device in one command (delta, trial, confirm), `ww dfu status`, `confirm`,
  `revert` (CLT-33); `ww dfu reboot --into updater` on an A/B app says it goes to the boot ROM.
- `ww stm32dfu read ADDR LEN [-o FILE]` (hexdump, or raw bytes into a file) and `ww stm32dfu erase ADDR | --sectors A..B` (CLT-34).
- `ww stm32dfu list | info | flash`: STM32 system bootloader in DFU mode over `ww_stm32_dfu`; `flash` takes an ELF or a binary (`--addr`), shows a progress bar, verifies by reading back, jumps to flash (`--leave-addr`, `--no-leave`) and with `--wait` / `--follow` follows a device that rebooted itself into the bootloader (CLT-34). Serial numbers of DFU devices complete for `--serial`. `info` shows the ROM bootloader version and id; `flash` notes after the jump that a V9.x bootloader needs a power cycle before the firmware can set up PWR.
- `--monitor=api`, `ww monitor` and `ww explain` show calls through a compact global trait id (API-20) by trait and resource name with their decoded values, as for `GlobalFull` paths; global trait calls of `ww info` and friends go out compact now (6 bytes for a `UserInfo` read).
- The tap shows what a call reads (TOOL-9, TOOL-14): `Observe` requests and their answers as property names with the modes asked and granted (`reading: on change; temperature: every 10 ms; budget 2000 B/s`), `PropertyUpdate` events as the properties they carry with typed values, batched updates included (`reading: MeterReading { vbus_in: 5231 mV, .. }, temperature: 33800 m°C`), calls through global traits as `ww_user_info::UserInfo.name` with their values (`ww info`, `ww report`, also when the command never introspects the device), values of calls with the units of their types.
- Global `--monitor[=frame|link|api]` (default `link`; `--monitor-bytes`, `--monitor-bits`) and `--capture FILE` on every command that opens a device connection (`info`, `observe`, `stream`, `introspect`, `dfu`, `counters`, `report`, `usb-loopback`) (TOOL-14): the command's own client is tapped from the link setup on, printed to stderr as `ww monitor` prints it (stdout stays the command's) and/or saved to a capture file `ww explain FILE` reads, e.g. `ww -l blinky --monitor=api info` shows its requests and the replies paired with them. Commands that don't connect, and `ww monitor` / `ww capture` / `ww stats`, refuse the flags. `ww monitor`, `ww capture` and `ww stats` are unchanged; `ww monitor --layer link|api` now prints a call's requests as they happen, in order with their replies (decoder fix in `wire_weaver_client`).

- `ww pins list` and `ww pins test` (TOOL-15): pin tests on any device serving `ww_pin_diag::PinDiag`, found through its introspection data (`--at` when it has several). `test POINTS` takes names, `P<n>` ids, ranges (`GPIO2..=GPIO7`) and globs (`'chain.*'`), checks pulls, shorts to GND, to the supply and between the points, prints a table with what wasn't checked or was refused, gives every point back at the end (also on Ctrl-C and errors) and exits 1 on a short. `--watch` points are only read, `--plan FILE` adds expectations, narrower allow lists and `same_net`, `--save FILE` writes what the board shows into the plan. Point names complete live from the device.
- `ww api scaffold --handler-model <M>` (SRV-21): `fn` or `async fn` per item as `handler_model` says, passed on to the printed `ww_codegen!` call.
- The link tap in the CLI (TOOL-14, on TR-14): `ww monitor [--layer frame|link|api] [--bytes] [--bits]` prints what crosses this command's own connection as it happens, from the link setup on: every frame with its pieces, every `ww_link` message with the frame bytes it came in, requests with their arguments and replies paired with their request by seq (explained by its method, no `--for` needed), link events. `ww stats [--every S]` prints framer and link statistics (fill, overhead, split messages, losses, reply times per method), `ww stats --file FILE` those of a capture. `ww capture -o FILE [--layer] [--duration S]` appends the tap's blocks to a file together with the device's API bundle; `ww explain FILE` prints a capture exactly as `ww monitor` printed it live, without the device. Ctrl+C ends them with the disconnect recorded. `ww capture` writes a new file as `FILE.partial` and renames it when done, refuses an existing one without `--append`, syncs by `--sync` (`1s` default, `250ms`, `blocks:N`, `none`) and stops for good at a failed write or sync; a capture is read up to its first damaged block, `--resync` reads on past damage.

- `ww api scaffold --observe-cells LEVEL` (API-50): a static `<Level>Cells` per level, its reader in
  `ObserveBatches::new` and `observe_cells = ".."` in the `ww_codegen!` call.

- `ww observe --samples MS` (API-39): every sample of the level's `+batched` properties, in batches at most `MS`
  old, one line per sample with its device time (the update's shared `sample_times`, API-49).

- `ww introspect` and `ww observe` show `ww_si::AnyQuantity` values (STD-37) with their units like typed quantities
  (`3300 mV`, `1013 mbar` for a unit the device sent).
- `ww introspect` (const values) and `ww observe` show `ww_si` quantities with their units: `3300 mV`,
  `0.00012 N·m/(rad/s)`, a unit marker `ww_si` doesn't know by its name (`1500 Rpm`); values are formatted by their
  types now (CLT-31).
- `ww api tree -t` shows generic definitions with their parameters (`struct Pair<A, B>`, `Window<const N: u64>`) and
  names them in fields; uses read `Pair<u8, u16>` (API-43). `ww api save` saves a snapshot again when only the ww_self
  format changed ("reformatted").

- `--link-setup-timeout-ms` (`WW_LINK_SETUP_TIMEOUT_MS`, `link_setup_timeout_ms` in ww.toml, CLT-30): how long to
  wait for the device to answer when connecting, instead of the transport's default.

- `ww observe <path> [--rate MS]` (TOOL-11): observes a trait level's `+observe` properties without generated
  code (`DynResource::observe`), printing each update's present values, the update rate and the link bytes/s it
  costs, until Ctrl+C. `<path>` is a dotted/indexed resource path (`motor`, `bank[0]`), empty for the API root;
  without `--rate` every property is observed on change, `--rate` asks for all of them periodically instead.
- `ww stream <path> [--batches]` (API-41): prints items of a plain, counted or reliable stream without generated
  code (`DynResource::stream` / `positioned_stream`), one per line, until Ctrl+C. `--batches` prints whole batches
  of a batched stream instead, each item with its own device time. A stream function with arguments isn't
  supported yet (no value-parsing convention in the CLI for method/stream arguments).
- `ww settings dump FILE --word-size --page-size [--base] [--format text|json]` (TOOL-12): decodes a
  `ww_settings::Store` flash dump, no device needed. Pages (header, sequence number, whether it's current), every
  item slot (valid, cut, garbage or erased, with offset, key, seq, length) and the current record of every key,
  cross-checked against a real `Store` over the same bytes (`ww_settings::dump`, which does the actual decoding).
- `ww usb-loopback` works again (TOOL-10), on the sans-IO event loop: progress bars per stage and a summary table
  (messages, per second, bytes per second, lost, corrupted); exits with an error on lost or corrupted messages or a
  failed test. Connects to any device without downloading its introspection, the link layer answers.
  `--packet-size` is the size of a link message (`max` by default: the largest both sides accept), with completion
  of `max` and a few sizes; a value that is not a number is an error instead of silently meaning `max`. The test's tunables are options under
  "Test tuning", defaults as before: `--echo-timeout-ms` (500), `--timeouts-in-a-row` (3), `--marker-every` (32),
  `--markers-in-flight` (2), `--rx-batch` (64), `--batches-in-flight` (2). Rates are always per second (no
  `/min` or `/d` for small ones); a stalled test hints at the tuning options instead of the cable.

- `ww info [--format json]` (CLT-25): firmware, board, ids, user label and last reset of any device, through the global
  `ww_firmware_info`, `ww_board_info`, `ww_uid` and `ww_user_info` traits, whatever the device's API and version; a
  trait the device doesn't implement is said so and the rest is shown.
- `ww report [-o FILE] [--elf PATH] [--force] [--format json]` (CLT-25): `ww info` plus the counters, the device's
  stored `defmt` log and the last reset's fault and stack addresses named with the ELF, decoded with the ELF found by
  the build id the device reports, in one file for a bug report. A part whose ELF isn't found says so.
- `ww elf add <elf|archive>` and `ww elf id` (CLT-25): the ELF directory `~/.cache/ww/elf`, filled from single ELFs
  or a release's `<firmware>-<version>-elf.tar.zst` (`cnt_core::elf`, shared with `cnt elf add`).
- `ww counters [read|watch|tui|reset|info]` (STD-25): the `cnt` counters of any device implementing
  `ww_counters::Counters`, decoded with the firmware's ELF found by the build id the device reports (`--elf` to
  give one, checked; `target/`, `WW_ELF_PATH`, `~/.cache/ww/elf` otherwise), a mismatch refused unless `--force`.
  The same list, watch, TUI and JSON views as `cnt` over a probe (`cnt_view`).
- `ww introspect` reads the `const` items (outside arrays of traits) and shows their values in the tree,
  `--no-values` skips that (API-36). `ww api scaffold --const-model "BOARD=fn"` prints the server's
  `<RootTrait>Consts` impl, a Rust const or a `fn` per item.
- `ww api tree` shows stream functions with their arguments and result and their delivery kind (API-31).
- `ww api tree` shows counted and reliable streams as `#[counted] stream` / `#[reliable] stream` (API-30).
- `ww api tree` and `ww introspect` show a method's `#[errors(..)]` (API-32), and with docs a `# Errors` section with
  each entry's doc line; `ww api check` reports changed lists as compatible.
- `ww api tree` and `ww introspect` also show the `#[errors(..)]` of stream functions and properties (API-32), with
  their `# Errors` sections.
- `ww api scaffold --omit i2c.pullups,reset` (API-16): no stubs for these optional items, `omit = [..]` in the
  generated `ww_codegen!`; stubs of the optional items it keeps name their omit path. `ww api tree` and
  `ww introspect` show `#[optional]` / `#[optional(group)]` and `(left out by this device)`.
- `ww api tree -t` and `ww introspect -t` mark `ww_error::CommonError` and the variants holding it (`Common(CommonError)
  common errors`, STD-16).
- `ww bootsel list | info | flash | reboot` (CLT-21): RP2040 / RP2350 boot ROMs in BOOTSEL mode over PICOBOOT
  (`ww_picoboot`), selected with `--serial` as other commands; `flash` writes a UF2 file or a raw binary (`--addr`),
  verifies it and reboots into it, with a progress bar; `--wait` waits for the boot ROM after the app rebooted into it
  and `--follow` for the app to come back. Shell completion of `--serial` lists BOOTSEL devices too.
- `ww dfu reboot [--into updater|app]`: reboots any device implementing `ww_dfu::BootControl`, whatever its API and
  version, through a global trait path (API-20, CLT-10).
- `ww --version` shows the git SHA (`-dirty` with uncommitted changes) and commit time.
- `ww api check` reports `MaxLen` bound changes: lowering or adding one is breaking, raising or removing one
  compatible (SW-19).
- `ww api tree` shows `#[credit]` sinks; `ww api scaffold` generates their `credit_<name>` handler (API-28).
- `ww api scaffold` generates handlers taking `_cx: &mut Context<..>`, `--medium <path>` sets the medium type.
- `ww api save <path>` saves all traits and types of a crate into `<path>/api_snapshots/<crate>_<version>.ron`, to be
  committed and kept unchanged. Re-running is a no-op, any change without a version bump is an error, doc-only
  changes included (they bump the compatible position), `--force` to overwrite.
- `ww api check <path>`, the evolution checker: compares a crate with its latest snapshot in `<path>/api_snapshots/`
  (or the one given with `--against`), lists breaking and compatible changes, and fails if the crate version is not
  bumped enough, doc-only changes included (compatible position).
- `ww api diff <path>` lists every change since the latest snapshot, doc comments included (as a line diff): added,
  removed and changed traits, resources, types, fields, variants and dependency versions, followed by the verdict of
  `ww api check`. Informational, never fails.
- `ww api check` and `ww api diff` also take a snapshot file as `<path>`, compared with the previous snapshot in the
  same directory.
- `ww api save` runs the same check before saving a snapshot of a new version, and refuses to save it if the version is
  not bumped enough since the previous snapshot (`--force` saves anyway).
- `ww introspect` prints the size of the full API and of the introspection data the device sent, which leaves out
  traits and types known from `ww_stdlib` snapshots.
- `ww introspect --raw-as-sent` prints the introspection data as the device sent it, before traits and types known
  from snapshots were put back.
- `ww introspect -t`/`--types` and `ww api tree -t`/`--types` also print all types the API refers to: structs with
  their fields, enums with their variants, size kind and repr.
- `ww api scaffold <path>` generates server side scaffold: a server struct, a stub returning `Unimplemented` for every
  method and property handler, stream and valid indices stubs, and the `ww_codegen!` invocation. Takes the same
  options as `ww_codegen!` (`--use-async`, `--method-model`, `--property-model`, `--alloc` for `no_alloc = false`,
  which is off by default here) plus `--server` for the struct name and `-o` to write to a new file. Replaces the
  unfinished `ww api server-methods`.

- `ww list`: lists connected USB devices with product, serial, API name and version, hash and user label, without
  opening them. Only devices matching the device selection are shown, `--all` includes devices without an API id,
  `--plain` prints one line per device.
- Global device selection flags, usable before or after any subcommand: `--serial` (substring), `--label`,
  `--product`, `--manufacturer`, `--api name[@req]`, `--vid-pid VID:PID`, `--usb-path BUS-PORTS` (as shown by
  `ww list`) and `--timeout-ms`. Each can also be set with an environment variable (`WW_SERIAL`, `WW_LABEL`, ...) or
  in the `[device]` table of a project `ww.toml` (current directory or its closest parent, `--config`/`WW_CONFIG` to
  point to another one, `--no-config` to ignore it). Precedence per setting: flag > env variable > ww.toml.
- `ww config show` prints the resolved device selection and where each setting comes from, `ww config save` writes
  the selection flags given on the command line into ww.toml (keeping comments), `ww config unset <keys>` removes
  them.
- `ww introspect` prints the device's resource tree (ids, methods with signatures, properties with access, streams,
  sinks, nested traits and arrays of resources, docs) followed by a summary: resource/trait/type counts, traits and
  types left out of the bundle, introspection data size in bytes, referenced crates and API hash. `--raw` prints the
  previous debug dump instead, `-d`/`--skip-docs` hides docs. It now fails with an error when the device provided no
  introspection data, instead of printing nothing. Only warnings and errors are logged, so connection progress
  messages no longer surround the output.
- `ww api tree <path>` works again, printing the same tree for an API crate from source (`--name` to pick the trait,
  `-d`/`--skip-docs`). The `--skip-reserved` flag is removed: reserved items are no longer part of the API model.

- Shell completions for bash, zsh, fish, elvish and PowerShell, generated by `ww` itself
  (`source <(COMPLETE=bash ww)`, see README): subcommands, flags, `ww config unset` keys and paths, plus values of
  `--serial`, `--label`, `--product`, `--manufacturer`, `--api`, `--vid-pid` and `--usb-path` taken from the
  connected devices. In bash, values containing spaces or other special characters are inserted single-quoted (or
  escaped for an already open quote), and values after `@`, `:` or `=` (`--api name@^0.1`, `--vid-pid c0de:cafe`,
  `--label=...`) complete as well.

- `ww bootsel flash` takes an ELF file straight from `cargo build`, detected by its magic bytes rather than its
  extension (CLT-21): `PT_LOAD` segments are written at their flash physical address, no `objcopy`/`elf2uf2` step
  needed; UF2 and raw binaries still work as before.

### Fixes

- `ww api scaffold` names types by their module path (`my_api::units::Volt`), like generated code (API-46).
- `ww info` and `ww report` exit with 0: they no longer end with "Called a method that required event loop to be running" (a second disconnect, see `wire_weaver_client`).
- `introspect` and `usb-loopback` never connected ("No devices found to connect to"): no interface was selected and
  `--serial` was not passed to the client. The only connected WireWeaver device is now used when no filters are given.
