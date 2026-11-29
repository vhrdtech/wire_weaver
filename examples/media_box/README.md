# media_box

The media box example: a TV box whose API (`media_box_api`) has mount slots served by other processes.

- `hub`: the home hub, serving `media_hub_api` on a local socket.
- `tv`: the box, mounting the hub at its `hub` slot and as the app `lights`, and forwarding calls there.
- `client`: generated clients of both APIs; the hub's reaches the lamp through the box.

Run each in its own terminal:

```sh
cargo run -p media_box --example media_hub
cargo run -p media_box --example media_box
cargo run -p media_box --example media_box_client
ww --websocket ws://127.0.0.1:8090/ introspect
```

The tests in `tests/it` run the same with the hub on a socket in a temporary folder and the box in process; they
check what the book shows against `docs/generated/media_box/`.
