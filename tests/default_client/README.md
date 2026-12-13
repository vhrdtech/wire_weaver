# default_client

> CLT-39: a command line client built with wire_weaver_client's default features, which reaches a device the hub holds

`default_client <socket>` connects to the simulated USB device on `<socket>` as any program does, with no word about
the hub, and prints the sum the device answers. It depends on `wire_weaver_client` with its default features only.

A workspace build unifies features, so it would pass even with the `hub` feature off by default. `just
test-default-client` builds the program alone and then runs `tests/hub_reconnect/tests/default_build.rs` with it.

See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture.
