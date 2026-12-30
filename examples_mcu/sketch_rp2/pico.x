MEMORY {
    /* The second stage of the boot, which embassy-rp brings: it sets up the flash. */
    BOOT2 : ORIGIN = 0x10000000, LENGTH = 0x100
    FLASH : ORIGIN = 0x10000100, LENGTH = 2048K - 0x100
    /* Four striped banks. The two banks of 4 KiB behind them are left out: flip-link moves the statics to the end. */
    RAM : ORIGIN = 0x20000000, LENGTH = 256K
}
