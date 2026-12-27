# ww_chorus_api

> Chorus's own bus roles: node discovery, node info and plug-and-play node ids

Every node of a Chorus bus sends a `Heartbeat` once a second, serves `BusNode` (its node info, and its node id and
bit rate set by its unique id) and asks an `Allocator` for a node id when it has none.

A node can also mount `TxWaits` in its own API. It shows how long the node's frames wait before they go on the bus.

See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture and
[documentation](https://vhrdtech.github.io/wire_weaver) for how to write an API crate.
