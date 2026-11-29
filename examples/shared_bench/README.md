# shared_bench

The host side of the shared bench example device ([shared_bench_api](../shared_bench_api)): its client, its server,
and the fixture simulated on a PC and served on a local socket, where the ww hub opens it as `ipc:<socket path>`.
The examples `shared_bench_sim`, `shared_bench_sweep` and `shared_bench_viewer` are the programs of book chapters
2.54 to 2.61 (book example A10). `shared_bench_hub_device` hosts the hub, the fixture and a sweep in one process for
the Python monitor's test in `shared_bench_py`.

```sh
cargo run -p shared_bench --example shared_bench_sim
cargo run -p shared_bench --example shared_bench_viewer
cargo run -p shared_bench --example shared_bench_sweep
```

It is `publish = false`, an example only.
