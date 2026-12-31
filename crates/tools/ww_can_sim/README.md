# ww_can_sim

> A simulated CAN and CAN FD bus for tests, without hardware and without a wall clock

Nodes share a bus in memory, and their controllers do what real ones do:

- Arbitration by identifier, and frame times with stuff bits
- RX FIFOs that overflow, and TX mailboxes that reorder frames
- Error frames, double reception, bus-off and the way back

A fault is there only when a test asks for it, and every run is the same. The log reads as `candump -L` writes it.
What the identifier's bits mean is up to the protocol under test.

See [Simulated CAN bus](../../../docs/transport/simulated_can.md) for how to test with it, and the
[main repo](https://github.com/vhrdtech/wire_weaver) for the full picture.
