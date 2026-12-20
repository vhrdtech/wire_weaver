# ww_can_sim

> A simulated CAN and CAN FD bus for tests, without hardware and without a wall clock

Nodes on a bus in memory, with what real controllers do: arbitration by identifier, frame times with stuff bits, RX
FIFOs and TX mailboxes that overflow and reorder, error frames, double reception, bus-off and the way back. Each fault
is there only when a test asks for it, every run is the same, and the log reads as `candump -L` writes it. It knows
nothing about what the identifier's bits mean.

See [Simulated CAN bus](../docs/transport/simulated_can.md) for how to test with it, and the
[main repo](https://github.com/vhrdtech/wire_weaver) for the full picture.
