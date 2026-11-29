# console

> The console example: a simulated device whose shell output goes out as a compressed counted stream, and its host side

`Device` keeps the state of its `output` stream as `ww_stream::codec::Compressed` around an LZ4 encoder of 20 KiB. A firmware would set it up in place in a `static`, and so does this example. `run` prints a boot log or frames of `top` into the stream, in chunks of `chunk` bytes.

`cargo run -p console --example console_ratio` opens the stream compressed and raw. It checks that the text arrives whole both ways and prints what each took on the link. `tests/it` runs it on tokio's paused clock and checks what it prints against the book's copy.

See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture and [documentation](https://vhrdtech.github.io/wire_weaver) for the step-by-step guide.
