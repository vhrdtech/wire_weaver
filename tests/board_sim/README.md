# board_sim

What the tests of a firmware client run on (`tests/board_peers`, `tests/client_routes`), without real time:

- `tasks`: tasks that are polled only when they were woken, so that a lost wakeup stops the test, and their clock.
- `line`: a line between two boards that a test cuts, holds up or loses messages on.
- `can`: a node of `ww_can_sim` on tokio's paused time.
