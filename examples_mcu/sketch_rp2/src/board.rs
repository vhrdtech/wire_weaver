//! What the sketch uses of a Pico or a Pico 2: the LED, the temperature sensor in the chip, the cable to the PC, the
//! serial number of the chip, and the way back to the boot loader.

use embassy_rp::adc::{self, Adc, Blocking};
use embassy_rp::gpio::{Level, Output};
#[cfg(all(feature = "usb", feature = "pico"))]
use embassy_rp::{
    Peri,
    flash::{Blocking as BlockingFlash, Flash},
    peripherals::FLASH,
};
use panic_probe as _;
#[cfg(feature = "usb")]
use static_cell::ConstStaticCell;
use ww_device::Instant;

#[cfg(not(any(feature = "pico", feature = "pico2")))]
compile_error!("choose the board: the feature `pico` or `pico2`");
#[cfg(all(feature = "pico", feature = "pico2"))]
compile_error!("choose one board: `--no-default-features` turns the Pico 2 off");
#[cfg(not(any(feature = "usb", feature = "rtt")))]
compile_error!("choose the cable: the feature `usb` or `rtt`");
#[cfg(all(feature = "usb", feature = "rtt"))]
compile_error!("choose one cable: `--no-default-features` turns USB off");

/// The cable to the PC: the board's USB connector.
#[cfg(feature = "usb")]
pub type Cable = crate::usb::UsbPort;
/// The cable to the PC: the debug probe.
#[cfg(not(feature = "usb"))]
pub type Cable = ww_sketch::RttPort;

/// Full scale of the ADC, in V: the 3.3 V rail of the board.
const VREF: f32 = 3.3;
/// Codes of the 12-bit ADC.
const CODES: f32 = 4096.0;

pub struct Board {
    led: Output<'static>,
    adc: Adc<'static, Blocking>,
    sensor: adc::Channel<'static>,
}

/// Set up the chip. Call it once.
///
/// It leaves the clocks at 125 MHz (Pico) and 150 MHz (Pico 2), and USB needs that: "Run clk_sys faster than clk_usb by
/// at least 10% when the peripheral is in use" (RP2350-E12 "Inadequate synchronisation of USB status signals", RP2350
/// A2 to A4; the same erratum of all RP2040 is RP2040-E16). `clk_usb` is 48 MHz.
pub fn init() -> (Board, Cable) {
    let p = embassy_rp::init(Default::default());
    let board = Board {
        led: Output::new(p.PIN_25, Level::Low),
        adc: Adc::new_blocking(p.ADC, adc::Config::default()),
        sensor: adc::Channel::new_temp_sensor(p.ADC_TEMP_SENSOR),
    };
    #[cfg(all(feature = "usb", feature = "pico2"))]
    let cable = Cable::new(p.USB, serial_number(chip_id()));
    #[cfg(all(feature = "usb", feature = "pico"))]
    let cable = Cable::new(p.USB, serial_number(flash_id(p.FLASH)));
    #[cfg(not(feature = "usb"))]
    let cable = Cable::init(now);
    (board, cable)
}

/// The ID of the chip, as the boot ROM of the RP2350 puts it into its USB serial number (datasheet 5.7.2: "uppercase hex
/// string of the device_id ; first 4 rows of OTP"), so a PC knows the same board before and after a restart into it.
/// A board with a white-label serial number in its OTP has that one in the boot ROM instead.
#[cfg(all(feature = "usb", feature = "pico2"))]
fn chip_id() -> u64 {
    embassy_rp::otp::get_chipid().expect("the rows of the chip ID are always readable")
}

/// The ID of the flash chip, which the Pico SDK uses as the ID of a Pico: the RP2040 has none, and its boot ROM shows
/// the same serial number on every board.
#[cfg(all(feature = "usb", feature = "pico"))]
fn flash_id(flash: Peri<'static, FLASH>) -> u64 {
    let mut id = [0; 8];
    // the size bounds reads and writes of the flash, the ID needs none
    Flash::<_, BlockingFlash, { 2 * 1024 * 1024 }>::new_blocking(flash)
        .blocking_unique_id(&mut id)
        .expect("the flash answers with its ID");
    u64::from_be_bytes(id)
}

/// `id` as 16 uppercase hex digits. Call it once.
#[cfg(feature = "usb")]
fn serial_number(id: u64) -> &'static str {
    static TEXT: ConstStaticCell<[u8; 16]> = ConstStaticCell::new([0; 16]);
    let text = TEXT.take();
    for (i, digit) in text.iter_mut().rev().enumerate() {
        let nibble = (id >> (4 * i)) as u8 & 0xF;
        *digit = b"0123456789ABCDEF"[usize::from(nibble)];
    }
    core::str::from_utf8(text).expect("hex digits are ASCII")
}

/// Restart into the USB boot loader of the boot ROM, as the BOOTSEL button does: it takes the next image.
///
/// embassy-rp asks the RP2350 to restart in 10 ms, so RP2350-E30 "reboot() API fails to reboot for delay_ms == 0" (A2 to
/// A4) doesn't apply.
pub fn enter_bootloader() {
    embassy_rp::rom_data::reset_to_usb_boot(0, 0);
}

/// The time since the start.
pub fn now() -> Instant {
    Instant::from_micros(embassy_time::Instant::now().as_micros())
}

impl Board {
    pub fn set_led(&mut self, on: bool) {
        self.led.set_level(Level::from(on));
    }

    /// The temperature of the chip, in °C; not a number when the ADC reports a failed conversion.
    ///
    /// `T = 27 - (V - 0.706) / 0.001721` (RP2040 datasheet 4.9.5, RP2350 datasheet 12.4.6), with typical values and no
    /// calibration: it can be several degrees off. A step of the ADC is 0.5 °C.
    pub fn temperature(&mut self) -> f32 {
        let Ok(code) = self.adc.blocking_read(&mut self.sensor) else {
            return f32::NAN;
        };
        let volts = f32::from(code) * VREF / CODES;
        27.0 - (volts - 0.706) / 0.001_721
    }
}
