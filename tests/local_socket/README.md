# local_socket

A simulated oscilloscope served on a local socket, and its generated client in another process. Both implement the one
local trait of `tests/local_socket_api`, so `tests/it.rs` calls every kind of item through it (CLT-57). The binary
serves the socket path that it gets as its argument; the tests of the Python modules start it too.
