# can_mcan_hil

This hardware test asks the FDCAN two questions that the reference manuals leave open. `McanHold` is right for both answers of each. The answers tell which of its precautions are needed.

1. Is the TX FIFO empty after all its requests were cancelled in one write, with one frame on the wire?
2. When does a cancellation end while the controller is bus-off?

It runs on two boards and replaces their firmware:

- `cargo b129a`: B129A with an STM32G0B1, FDCAN1 on PD1 and PB8.
- `cargo b135b`: B135B with an STM32H725, FDCAN1 on PB9 and PB8.

Run it in this directory. Choose the probe with `PROBE_RS_PROBE=VID:PID[:SERIAL]` when more than one is connected.

The first part runs in internal loopback and needs no bus. A wrong delay compensation makes CAN FD frames fail there until the controller is bus-off.

The second part runs on the bus at 1 Mbit/s with classic frames. Connect a node that acknowledges them, with the bus terminated. Without such a node the order of the frames is not checked. When the test asks for it, short CAN_H to CAN_L for 100 ms or longer. Each short gives the answer for frames that waited before the bus-off and for one that was requested during it. The test then waits for the next short.

The lines that start with `ANSWER 1`, `ORDER` and `ANSWER 2` are the result. The lines before them show each change of the TX registers with its time.

## Results

28 December 2026, B129A (STM32G0B1) and B135B (STM32H725):

- The FIFO was empty in all 6 and all 16 trials, at most 4 µs after the last request ended. The frames queued after that were sent in order.
- A cancellation in bus-off ended within 6 µs, for frames that waited before and for one requested during it. No cancelled frame was sent after the recovery. On the B129A this was asked 66 times with a short on the bus, on the B135B only in internal loopback.
