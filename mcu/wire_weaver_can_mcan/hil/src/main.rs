//! What the FDCAN of an STM32 does after frames were cancelled, where the reference manuals don't say it. The answers are
//! printed over RTT, see the README beside it.
#![no_std]
#![no_main]

mod board;
mod bus_off;
mod empty_fifo;
mod frames;
mod registers;

use canzone::config::FrameTransmissionConfig;
use cortex_m_rt::entry;
use defmt::{info, unwrap};
use defmt_rtt as _;
use panic_probe as _;

use frames::Kind;

#[entry]
fn main() -> ! {
    let mut can = board::init();
    info!("=== {}", board::NAME);
    can.set_frame_transmit(FrameTransmissionConfig::AllowFdCanAndBRS);

    let mut can = unwrap!(can.into_internal_loopback().map_err(|(e, _)| e));
    empty_fifo::run("internal loopback", &mut can);
    bus_off::run("internal loopback", &mut can, Kind::Failing);

    let can = unwrap!(can.into_config_mode().map_err(|(e, _)| e));
    let mut can = unwrap!(can.into_normal().map_err(|(e, _)| e));
    empty_fifo::run("bus", &mut can);
    info!("=== short CAN_H to CAN_L now, for 100 ms or longer, as often as you like");
    loop {
        bus_off::run("bus", &mut can, Kind::Classic);
    }
}
