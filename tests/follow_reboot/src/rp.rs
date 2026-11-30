//! The RP2350 boot ROM in BOOTSEL mode as the updater of a [crate::SimDevice]: [ww_picoboot::sim::SimRp2350] holds
//! the flash the app boots from, under the serial number the boot ROM reports (the chip id).


use ww_picoboot::proto::{
    FLASH_BASE, REBOOT2_TYPE_BOOTSEL, REBOOT2_TYPE_MASK, RP2350_BOOTSEL_PID, RPI_VID,
};
use ww_picoboot::sim::SimRp2350;

use crate::{Reboot, SimDevice, SimUpdater, UsbIdentity};

/// The RP2350 boot ROM.
#[derive(Clone)]
pub struct RpRom(pub SimRp2350);

impl SimUpdater for RpRom {
    fn usb(&self) -> UsbIdentity {
        UsbIdentity {
            vid: RPI_VID,
            pid: RP2350_BOOTSEL_PID,
            manufacturer: "Raspberry Pi",
            product: "RP2350 Boot",
        }
    }

    fn bootable(&self) -> Option<u32> {
        crate::bootable_with(|addr, len| self.0.flash(addr, len), FLASH_BASE)
    }

    fn enter(&self) {
        self.0.reset();
    }

    fn reboot(&self) -> Option<Reboot> {
        self.0.reboot_request().map(|r| Reboot {
            delay: r.delay,
            into_updater: r.flags & REBOOT2_TYPE_MASK == REBOOT2_TYPE_BOOTSEL,
        })
    }
}

/// A simulated rePort-like RP2350 with chip id `chip_id` and `flash` at the start of flash.
pub fn start(chip_id: u64, flash: &[u8]) -> SimDevice<RpRom> {
    let sim = SimRp2350::new(chip_id, 256 * 1024);
    sim.preload(FLASH_BASE, flash);
    SimDevice::start(sim.serial(), "sim rePort", RpRom(sim))
}

