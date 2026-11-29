# dissector

> Client of the packet dissector example, and the device simulated on a PC over WebSocket

The book's chapter "Keyed arrays" runs it. In one terminal:

```sh
cargo run -p dissector --example dissector_sim
```

In another:

```sh
cargo run -p dissector --example dissector_flows
```

The API is in `dissector_api`.
