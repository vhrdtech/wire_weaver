# follow_reboot

The CLT-21 test harness: a simulated device whose app reboots into an updater that speaks no WireWeaver (`SimUpdater`), comes back as that USB device under the same serial number, takes a new image and boots it. Its tests use a plain loader; ww_stdlib's `ww_boot_rom` puts the simulated RP2350 and STM32 boot ROMs under it. Its API is `follow_reboot_api`; see `docs/advanced/follow_reboot.md`.
