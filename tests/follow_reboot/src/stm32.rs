//! The STM32 system bootloader as the updater of a [crate::SimDevice]: [ww_stm32_dfu::sim::SimStm32Dfu] comes back
//! as `0483:df11` under the serial number the bootloader forms from the chip's unique id
//! ([ww_stm32_dfu::rom_serial]), takes a new image over DfuSe and jumps to flash.

use std::time::Duration;

use ww_stm32_dfu::proto::{ROM_DFU_PID, ST_VID};
use ww_stm32_dfu::sim::SimStm32Dfu;

use crate::{Reboot, SimDevice, SimUpdater, UsbIdentity};

/// Where the app starts, the start of flash.
pub const FLASH: u32 = 0x0800_0000;

/// The STM32 system bootloader.
#[derive(Clone)]
pub struct Stm32Rom(pub SimStm32Dfu);

impl SimUpdater for Stm32Rom {
    fn usb(&self) -> UsbIdentity {
        UsbIdentity {
            vid: ST_VID,
            pid: ROM_DFU_PID,
            manufacturer: "STMicroelectronics",
            product: "STM32  BOOTLOADER",
        }
    }

    fn bootable(&self) -> Option<u32> {
        crate::bootable_with(|addr, len| self.0.memory(addr, len), FLASH)
    }

    fn enter(&self) {
        self.0.reset();
    }

    /// In DFU until the host leaves it, then straight to the app.
    fn reboot(&self) -> Option<Reboot> {
        self.0.left().map(|_| Reboot {
            delay: Duration::ZERO,
            into_updater: false,
        })
    }
}

/// A simulated B135-like STM32H72x with unique id `uid` and `flash` at the start of flash.
pub fn start(uid: [u32; 3], flash: &[u8]) -> SimDevice<Stm32Rom> {
    let sim = SimStm32Dfu::h72x(uid);
    sim.preload(FLASH, flash);
    SimDevice::start(sim.serial(), "sim B135", Stm32Rom(sim))
}
