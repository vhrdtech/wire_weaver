# capture

The logic analyzer example: the device of `capture_api` simulated on a PC and served over WebSocket, and its host side.

```sh
cargo run -p capture --example capture_sim
```

The simulated inputs follow a binary counter, so a recording can be checked sample by sample. The Python scripts that
read it are in `examples/capture_py`.
