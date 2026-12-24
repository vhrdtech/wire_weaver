# client_routes

Tests of the streams, observed properties and sinks of a firmware client (`ww_codegen!(.., client = "embedded",
use_async = true)`), against a board that serves `client_routes_api`. Time is simulated or paused.

| File | Holds |
|---|---|
| `src/device.rs` | the board, and the handle a test drives it with |
| `src/harness.rs` | the client and its board on a line (`on_line`) or a simulated CAN bus (`on_can`) |
| `src/fixture.rs` | the board serves every kind of route, asked without a client |
| `src/streams.rs` | streams (CLT-127) |
| `src/observe.rs` | observed properties (CLT-128) |
| `src/sinks.rs` | sinks (CLT-129) |
| `src/reopen.rs` | a route dropped and opened again before the loop saw either |
| `src/book.rs` | the code of the book page `docs/advanced/board_calls_board.md` |
