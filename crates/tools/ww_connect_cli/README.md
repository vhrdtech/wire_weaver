# ww_connect_cli

> Connecting from a command line: a spinner, a list to choose one of several devices from, the time of each phase

What the command line of a device shows while it connects. `ConnectUi::run` calls the program's own connect function
with a spinner on stderr. When several devices match, it asks which one at a terminal. Without a terminal it fails
with the devices, one per line, and the flag and variable that choose one. `ConnectUi::show_phases` prints the time of
each phase of the connect, for a program's `-v`.

`wire_weaver_client` itself never prints or asks. `cargo run -p connect_cli` in the repository shows the list with
made-up devices.

See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture and
[documentation](https://vhrdtech.github.io/wire_weaver) for the step-by-step guide.
