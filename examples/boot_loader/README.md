# boot_loader

> The bootloader example: fetches a firmware image from a main board over a serial line, with the blocking client for firmware

`update` connects to the main board, reads the image of `boot_api` in pieces of 128 bytes, writes them into a `Slot` and checks the CRC-32. It has no executor, no interrupts and no allocator. The client's buffers are on its stack. A piece whose answer got lost is read again.

`cargo nextest run -p boot_loader` runs it against a simulated main board, over packets and over a serial line with noise on it. `examples_mcu/mcu_qemu` weighs it as firmware (`just client-budget`).
