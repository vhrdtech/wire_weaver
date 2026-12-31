# chorus_node_api

Boards for the tests of Chorus. Two are on the bus of `chorus_bus_api` (CBUS-3), each with its own point-to-point API: a joint board, and a torso
that has an inertial sensor deeper in its API and no joint. Used by `tests/chorus`.

`locked_board::LockedBoard` has an item of each effect, for the lock of a node (CBUS-26).
