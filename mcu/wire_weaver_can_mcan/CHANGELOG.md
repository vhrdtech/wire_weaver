# wire_weaver_can_mcan changelog

## Unreleased

### Breaking

- Needs canzone 0.7.1; firmware that names canzone needs it too.
- `McanCan::split_held` panics when the TX elements of the message RAM layout are shorter than its frames (TR-51).
- Needs canzone 0.6.11: update canzone in the lock file of the firmware (TR-51).
- Takes canzone 0.6.0; firmware that names canzone needs it too.
- `McanCan::new` takes an `RxQueue`: a node that sends or runs a handler loses no received frames; declare one as a `static` (TR-45).
- The driver crate is `canzone` 0.4, was `mcan`: firmware names it `canzone` in Cargo.toml and in paths.
- `McanCan::new` takes no `FdCanInstance`: drop the argument, the driver knows its instance (CBUS-3).

### Changed

- After a hold, the frame in the place of the next slot is read first, without a wait (TR-51).
- A slot or a stop needs only one frame read from the TX FIFO before it, not all of them (TR-51).
- `McanRx` has `has_frame`: redundant buses look at an empty queue without the upkeep of the controller (TR-49).
- `McanRedundantTx` and `McanHeldTx` tell whether the node is error passive, so a busy bus isn't taken for a broken one (TR-49).
- `McanRedundantTx` and `McanHeldTx` cancel only the oldest frames when no other bus sent the later ones (TR-49).
- `McanRedundantTx` and `McanHeldTx` tell how many frames were unsent at a bus-off, `CanQueueState::unsent_at_off` (TR-49).
- The hold reads the controller once in each step, and only the outcomes of ended frames: shorter interrupts (TR-51).
- During a hold the CAN interrupt leaves waiting frames to the interrupt of the schedule, which gives way between them (TR-51).
- `set_filters_with_stop`: filters for several groups share one stop filter, which also takes the stops to other groups (CBUS-24).
- `McanHeldTx` reads received frames for the interrupt of a schedule: fewer are lost on an STM32G0 (TR-51).
- On an STM32G0B1 with two buses the longest critical section takes 74 µs instead of 160 µs (TR-51, TR-54).

### Features

- `McanCan::split_blocking` and `reconfigure_blocking`: the halves for a blocking server, without an executor (CBUS-3).
- Feature `slot-timer` includes the start by timer and DMA, `McanCan::with_slot_dma`; `slot-interrupt` leaves it out (TR-55).
- A firmware with `slot-timer` takes more flash, also without `with_slot_dma`: use `slot-interrupt` to avoid that (TR-55).
- Starting slots by DMA changes no message: old and new nodes still share a bus (TR-55).
- Waiting for an empty TX FIFO and copying the next held frame are two critical sections (TR-51, TR-53).
- Feature `slot-servo`: the driver gives a schedule the timestamps of its slots, and the server only the others (CBUS-23).
- `McanHeldTx` has `CanHold::request_slot`: with several buses, each starts a slot before the bookkeeping of any (CBUS-23).
- `McanRx` has `next_priority`: redundant buses lose no frame behind one of another priority (TR-49).
- A new slot value or time sync replaces the oldest one when the urgent places of `RxQueue` are full (TR-45).
- With a hold, received frames no longer wake a waiting sender, which saves time on an STM32G0 (TR-51).
- `RxQueue` keeps 8 more places for slots and the time sync, which the server gets first; `URGENT` changes it (CBUS-23).
- `McanCan::rx_lost` counts the lost stops, frames of priority 6 and others apart (CBUS-23).
- The interrupt of a stop reads no other frames, so it no longer delays the slot timer; the stop passes them (TR-52).
- `McanHeldTx` prepares a slot's frame ahead, so that one register write starts it at its time (CBUS-23).
- Interrupts are masked for the copy of one frame at most, no longer for a whole FIFO (TR-51, TR-52).
- `McanHeldTx::late_levels` counts how often the TX FIFO took over 10 µs to tell that it is empty (TR-51).
- `McanHeldTx` fails for a frame the controller can never send; `refused` counts those dropped in an interrupt (TR-51).
- Feature `slot-timer`: `McanSlotTimer` runs a schedule's slots on a timer channel that the firmware chooses (CBUS-23).
- `McanSlotTimer::new` panics when its clock is embassy-time with fewer than 1 000 000 ticks per second (CBUS-23).
- `McanCan::tx_waits` no longer counts a frame that a hold takes back as never sent (TR-50).
- Feature `hold`: `McanCan::split_held` holds waiting frames back for a schedule, on the STM32G0 and H7 (TR-51).
- `McanHeldTx` sends a stop before the waiting frames; on the H7 `split_held_with_stop_buffer` uses a TX buffer (TR-53).
- A `McanHold` with a `MaxAge` drops published values that waited too long, on one bus or several (TR-54).
- `StopReceiver`: a frame of priority 7 calls a function of the firmware in an interrupt, before the server gets it (TR-52).
- For `StopReceiver`, all nodes and hosts need a version after 0.27.2: older ones send the time sync at priority 7 (TR-52).
- Feature `tx-waits`: `McanCan::with_tx_waits` measures how long each sent frame waits, by priority, for debugging a bus (TR-50).
- Feature `redundant`: `McanCan::split_redundant` for two redundant buses; bus-off drops the waiting frames, `CanQueue` cancels them (TR-49).
- After bus-off the driver waits 10 to 200 ms before it returns, longer while the fault stays: turn canzone's automatic recovery off (TR-46).
- `McanCan::with_bus_off_recovery` sets other waits, `take_bus_offs` counts bus-offs (TR-46).
- `McanCan::take_rx_queue_peak` tells how full the `RxQueue` got, to choose its size (TR-45).
- `with_timestamps` stamps marked sent frames too: a node can be its bus's time leader; `take_lost_tx_stamps` counts losses (CBUS-20).
- `McanCan::with_timestamps` stamps received frames by the FDCAN's counter, for the bus's time (CBUS-5).
- `McanCan::reconfigure` sends the queued frames, then sets filters or bit timing for a new node id or bit rate (CBUS-2).
- A frame waits at most `SEND_TIMEOUT` for the bus, so a node alone on it keeps serving its other links (TR-6).
- `set_filters` rejects frames for other nodes in the controller, on the STM32G0 and H7 (CBUS-3).
- `McanCan`, `McanTx`, `McanRx`: the `ww_device::can` medium on canzone's FDCAN driver for STM32 G0 and H7 (TR-6).

### Fixes

- An STM32G0 loses fewer received frames: the CAN interrupt reads both controllers between the waiting frames it moves (TR-51).
- The docs name interrupt levels that an STM32G0 has: P0, P4, P8, P12. With P1 to P3 a stop waited (TR-52).
