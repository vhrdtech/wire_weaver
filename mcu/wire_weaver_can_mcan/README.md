# wire_weaver_can_mcan

This crate runs the CAN medium of `ww_device` on the FDCAN controllers of STM32 G0 and H7 parts. It uses the `mcan` driver from the [canzone](https://github.com/romixlab/canzone) repository.

`McanCan` owns the controller and lends out a transmit half and a receive half. The halves go into `ww_device::can::CanSink` and `ww_device::can::CanSource`, which carry WireWeaver messages in 29-bit identifier frames. Frames leave through the TX FIFO only, so they reach the bus in the order the firmware queued them. On the STM32H7, `set_filters` keeps the frames for other nodes out of the RX FIFO. A frame lost to a full RX FIFO is counted in the link statistics.

Choose the chip family with the `g0` or `h7` feature. Both interrupt vectors of the instance must call `wire_weaver_can_mcan::on_interrupt`.

The firmware `examples_mcu/nucleo_g0b1re/src/bin/can_blinky.rs` shows the whole setup on an STM32G0B1. The CAN transport page of the WireWeaver book explains the frame layout.
