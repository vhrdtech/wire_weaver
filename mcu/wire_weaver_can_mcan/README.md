# wire_weaver_can_mcan

This crate runs the CAN medium of `ww_device` on the FDCAN controllers of STM32 G0 and H7 parts. It uses the [canzone](https://github.com/romixlab/canzone) driver.

`McanCan` owns the controller and lends out a transmit half and a receive half. The halves go into `ww_device::can::CanSink` and `ww_device::can::CanSource`, which carry WireWeaver messages in 29-bit identifier frames. Frames leave through the TX FIFO only, so they reach the bus in the order the firmware queued them. `set_filters` keeps the frames for other nodes out of the RX FIFO.

The interrupt moves received frames into an `RxQueue`, a `static` of the firmware. The server reads nothing while it sends or runs a handler, and the controller of a G0 keeps only 3 frames, so the queue holds what the other nodes send meanwhile. `RxQueue<32>` holds 32 classic frames in 2 KB of RAM, with 8 more places for the slots of a schedule and the time of the bus. Ordinary frames never take these places, and the server reads stops and slots before them. Lost frames are counted in the link statistics, and `McanCan::rx_lost` tells which kind was lost.

`McanCan::with_timestamps` stamps the frames with the time they started, so a node can follow its bus's time or be its leader. The firmware runs TIM3 at 1 MHz over all 16 bits, selects it with `TimestampSource::FromTIM3`, and passes a function that reads its clock and TIM3 in one critical section. On an H7, the message RAM layout needs a TX event FIFO for the leader, for example with 4 elements.

A node on two redundant buses turns on the feature `redundant` and takes the halves of each controller from `McanCan::split_redundant`. Its transmit half implements `ww_device::can::CanQueue`. When a controller goes bus-off, the interrupt drops the frames that wait in its TX FIFO, because the other bus delivers them. On a single bus they stay in the FIFO and go out after the recovery.

The feature `hold` lets a node take its waiting frames back. `McanCan::split_held` takes a `McanHold`, a `static` of the firmware, and gives a transmit half for the server that is also the handle of an interrupt. A schedule holds the waiting frames back while its slots have the bus. A stop goes before all frames that wait. With a `MaxAge`, a published value that waited too long is dropped. On an STM32H7, `McanCan::split_held_with_stop_buffer` puts the stop into a TX buffer of its own, and the FIFO then takes one frame at a time.

The feature `slot-timer` adds `McanSlotTimer`, the timer of a schedule. The firmware gives it a timer, a channel and the function that `with_timestamps` takes, so TIM3 can do both. The documentation of the type explains the interrupt priorities.

With `slot-timer`, a timer and DMA start the frame of a slot, so that no other interrupt can delay it. `McanSlotTimer::slot_dma` takes a second channel of TIM3 and a channel of DMA1 for each controller, and `McanCan::with_slot_dma` gives them to it. The word that the DMA reads must be in memory that DMA1 reaches, so not in the DTCM of an STM32H7. On two full buses, 96 to 98 % of the slots started within 4 µs of their time, on both of them. A firmware that needs these channels for something else doesn't call `with_slot_dma`, and the interrupt starts its frames. The feature `slot-interrupt` in place of `slot-timer` also leaves the code for the DMA out.

The feature `slot-servo` lets the slots of a schedule find their start offset by themselves, from the timestamps of `with_timestamps`. `SlotStart` in the firmware is then only the value to begin with.

The feature `tx-waits` helps to debug a bus. `McanCan::with_tx_waits` takes a `static` `TxWaits`, and `McanCan::tx_waits` then tells for each priority how long the frames waited before they went on the bus, which frame waited longest, and how many never went out. It needs `with_timestamps`. While the probe is on, a schedule prepares no slot ahead, so slots start later. Without the feature the driver is the same as before.

A node that must react to a stop at once takes a `StopReceiver`. A frame of priority 7 then calls a function of the firmware in an interrupt of its own, before the server gets the frame. `set_filters_with_stop` puts these frames into the second RX FIFO, `McanCan::new_with_stop` takes the receiver, and `StopReceiver::on_interrupt` belongs into the vector of interrupt line 1. A node without it has the same filters and the same code as before.

A firmware without an async executor, such as a bootloader, calls `McanCan::split_blocking` in place of `split`. `CanSink` takes the transmit half, which spins until the FIFO has room. The main loop takes each frame from the receive half and gives it to `Server::on_can_frame`.

Choose the chip family with the `g0` or `h7` feature. Without a `StopReceiver`, both interrupt vectors of the instance must call `wire_weaver_can_mcan::on_interrupt`. On an STM32G0, FDCAN1 and FDCAN2 share both vectors, so with both in use each handler calls it once per instance.

On an STM32H7, the interrupts spend most of their time on memory. Put the `static`s of this driver into the DTCM, or the whole RAM of the firmware. The AXI SRAM is slow without the data cache: on an STM32H725 at 128 MHz, the interrupt of a slot took 237 µs with the data there and 115 µs with the data in the DTCM, and that of a frame 40 µs and 23 µs. The `static`s of `canzone` 0.6.10 can go there with a line in the linker script, see its README. The word for the DMA stays in the AXI SRAM.

The directory `hil` has a hardware test for two boards. It shows what the controller does after frames were cancelled. The directory `hil_slots` has another one, which measures the slots of a schedule, stops, and ordinary traffic on a bus of two boards.

The firmware `examples_mcu/nucleo_g0b1re/src/bin/can_blinky.rs` shows the whole setup on an STM32G0B1. The CAN transport page of the WireWeaver book explains the frame layout.
