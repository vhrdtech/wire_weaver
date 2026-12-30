MEMORY {
    /* 2 MiB is what every board with an RP2350 has at least; a Pico 2 has 4 MiB. */
    FLASH : ORIGIN = 0x10000000, LENGTH = 2048K
    /* Eight striped banks. The two banks of 4 KiB behind them are left out. */
    RAM : ORIGIN = 0x20000000, LENGTH = 512K
}

SECTIONS {
    /* What the boot ROM looks for in the first 4 KiB of the flash, right behind the vector table. */
    .start_block : ALIGN(4)
    {
        __start_block_addr = .;
        KEEP(*(.start_block));
        KEEP(*(.boot_info));
    } > FLASH
} INSERT AFTER .vector_table;

/* the code starts behind it */
_stext = ADDR(.start_block) + SIZEOF(.start_block);

SECTIONS {
    /* The end of the image for the boot ROM. */
    .end_block : ALIGN(4)
    {
        __end_block_addr = .;
        KEEP(*(.end_block));
    } > FLASH
} INSERT AFTER .uninit;

PROVIDE(start_to_end = __end_block_addr - __start_block_addr);
PROVIDE(end_to_start = __start_block_addr - __end_block_addr);
