# boot_api

> API of the bootloader example: a main board hands out the firmware image of a smaller one, piece by piece

The main board implements `Images`, the bootloader of the smaller board calls it. `info` tells the length and the CRC-32 of the image, `read` returns up to 128 bytes of it. Reading changes nothing, so a bootloader whose answer got lost asks again.

The bootloader is in `examples/boot_loader`.
