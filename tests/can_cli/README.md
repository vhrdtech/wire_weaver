# can_cli

TEST-48: the `ww` binary on a CAN bus, end to end. The binary `ww_loop` is `ww` with a `loop` bus registered: a joint
board of `chorus_node_api` on an in-process wire, on the real clock. The tests run `ww_loop` as a separate process and
check that each command reaches the board and closes the bus when it ends, also when stopped by SIGINT.

A test crate of the runtime layer, never published. It may depend on the framework crates and the `chorus` fixtures.
