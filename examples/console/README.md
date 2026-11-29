# console

> The console example: a simulated device whose shell output goes out as a compressed counted stream, and its host side

Depends on `console_api`, `wire_weaver`, `wire_weaver_client`, `ww_client_server`, `ww_device`, `ww_lz4`, `ww_si` and `ww_stream` (`lz4` feature). `Device` keeps the state of the `output` stream as `ww_stream::codec::Compressed` around an LZ4 encoder of 20 KiB, set up in place in a `static` the way a firmware does it; `run` prints a boot log or frames of `top` into the stream in chunks of `chunk` bytes. `cargo run -p console --example console_ratio` opens the stream compressed and raw, checks that the text arrives whole both ways and prints what each took on the link; `tests/it` runs it on tokio's paused clock and checks what it prints against the book's copy.

See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture and [documentation](https://vhrdtech.github.io/wire_weaver) for the step-by-step guide.
