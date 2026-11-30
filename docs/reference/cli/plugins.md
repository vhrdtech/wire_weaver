---
level: advanced
---

# Plugins

`ww NAME ARGS..` runs the program `ww-NAME ARGS..` found on `PATH`, the way `cargo` does for `cargo-NAME`. It is for a
command that needs more than `ww` should carry, such as updates of chunky devices (`ww-chunky`). The commands of the
repositories built on WireWeaver, `ww logring` and `ww chunky`, are part of the `ww` of ww_tools and need no plugin;
plugins are for other tools.

The [[device selection]] that you give before `NAME` reaches the plugin as the `WW_*` environment variables
(`ww --serial 4B33 chunky status` runs `WW_SERIAL=4B33 ww-chunky status`). The plugin finds
[`ww.toml`](files.md#ww-config) by itself, and its exit code is the exit code of `ww`. A name that is no built-in
command and not on `PATH` is an error that names `ww-NAME`.

## Completion

The shell completion lists the plugins that it finds on `PATH` and asks them for the words after their name.
`ww foo <TAB>` gives what `ww-foo` completes, with live values, because a plugin completes its [[device selection]] as
`ww` does. The completion runs a `ww-*` program with the typed words only after it answered the probe
`ww-NAME --ww-plugin` with the line `ww-plugin 1`. It remembers the answer per path and modification time in
`~/.cache/ww/plugins`.

The completion lists any other program called `ww-something` and never runs it. A plugin also completes on its own (`ww-chunky --help`,
`COMPLETE=fish ww-chunky`).

## Forwarding

A command can forward a subcommand to another command (`registry::Forward`): `ww dfu flash ARGS..` is `ww chunky flash
ARGS..`. When the binary links that command, it runs in the same process with the device flags typed before and after it.
The completion then uses it too. Otherwise the plugin of that name runs, as above.

## Writing a plugin

A plugin depends on the library crate `wire_weaver_cli`, whose public plugin API is `wire_weaver_cli::plugin`. Follow
these steps:

1. Flatten `DeviceArgs` into your command line.
2. Resolve the selection with `Selection::resolve(&matches, false)`, and connect with `selection.client_config()`, as
   every `ww` command does, with the same flags, environment variables and `ww.toml`.
3. To use a device for the plugin alone, [[claim]] it from the [[hub]] with `take_exclusive`, or call `connect`, which
   does both.
4. Show every string that a device or the hub hands over through `Untrusted` or `escape`.
5. Call `plugin::complete_if_requested(Cli::command)` first in `main`, which answers the completion queries of `ww` and
   the probe `--ww-plugin` with `ww-plugin 1`. The `1` is the version of this handshake.

`ww_chunky` in chunky_mcu_updater is an example. A program that links `wire_weaver_cli` and `ww_std_cli` and registers
its own commands (`wire_weaver_cli::registry::CommandDef`) is a whole `ww` with more commands, instead of a plugin.
