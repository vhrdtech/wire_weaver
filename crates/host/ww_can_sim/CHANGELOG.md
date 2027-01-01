# Changelog

## Unreleased

### Fixes

- `HoldDriver` takes a slot or a stop once the frame in its mailbox was read, not all of them (TR-51).
- `Bus::sleep` wakes only at its time, not with every event on the bus: tests take a third of the CPU time (TR-29).
- Tasks that sleep until the same time wake in the order they began to (TR-29).
- `HoldDriver` with a maximum age drops a value on time on a bus that was down before it was queued (TR-54).
- A frame cancelled on the wire no longer goes out after a bus-off that interrupts it (TR-51).
- A quiet bus no longer steps the clock through every millisecond: long waits in tests pass at once (TR-29).
- `Node::abort_pending`: mailboxes cancelled behind a frame on the wire stay taken until it ends (TR-51).

### Features

- `HoldDriver` has `CanHold::clear_way`: the frame in the mailbox of the next slot comes back first (TR-51).
- `Driver` and `HoldDriver` tell whether the controller is error passive, `CanQueueState::is_error_passive` (TR-49).
- `Node::abort_all_but` drops the oldest frames; `Driver` and `HoldDriver` have `CanQueue::cancel_all_but` (TR-49).
- `Driver` and `HoldDriver` tell how many frames were unsent at a bus-off, `CanQueueState::unsent_at_off` (TR-49).
- `HoldDriver::with_slot_hardware` and `start_armed`: a node whose hardware starts the frames of slots (TR-55).
- Feature `slot-servo`: `HoldDriver` tells a schedule when its slots started on the wire (CBUS-23).
- `HoldDriver` has `CanHold::request_slot` (CBUS-23).
- `HoldDriver::in_pieces`: its steps leave the frames to `CanHold::go_on`, as a driver with short critical sections (TR-51).
- `HoldDriver` is a `BlockingCanTx` too, for a blocking server with a schedule (CBUS-23).
- `HoldDriver` tells a schedule what became of its slots' frames (CBUS-23).
- `NodeConfig::stop_buffer` and `Node::try_send_stop`: a dedicated TX buffer beside the FIFO; `HoldDriver` sends stops (TR-53).
- `HoldDriver::with_max_age` drops old published values, `with_stops_on_every_bus` keeps a stop on each bus (TR-54, TR-53).
- `HoldDriver` has `CanHold::drop_held` and `CanTx::set_age` (TR-51, TR-54).
- `Node::reset` and `HoldDriver::reset`: the controller goes through its configuration mode and forgets its frames (TR-51).
- `HoldDriver`, `Node::take_back` and `Node::set_interrupt_delay`: a node whose frames are held back for a schedule (TR-51).
- `Bus::beside`, `Node::set_connected`, `NodeConfig::cancel_at_bus_off` and `Driver` as a `CanQueue`: nodes on several buses (TR-49).
- `Driver` is a `BlockingCanTx` too, over `Node::try_send_marked`, for a blocking server (CBUS-13).
- Timestamps: `Received::started`, `Node::send_marked`, `NodeConfig::cable`, and `Crystal`, a node's drifting clock (CBUS-5).
- `Driver` (feature `ww_device`): a simulated node as the CAN driver of a `ww_device` server or link (TR-29).
- New crate (TR-29): `Bus`, `Node`, `Frame` and `Fault` simulate a CAN and CAN FD bus on tokio's paused clock.
