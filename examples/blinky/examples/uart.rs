//! Blinks a board on a serial line, through a USB-to-serial cable or a UART of a Linux board.
//!
//! `cargo run -p blinky --features uart --example blinky_uart -- /dev/ttyUSB0 921600`

use anyhow::Result;
use blinky::Blinky;
use clap::Parser;
use wire_weaver_client::BaudRate;

#[derive(Parser)]
struct Args {
    /// The serial port: /dev/ttyUSB0, COM3
    port: String,
    /// The baud rate the device is set to
    #[arg(default_value_t = 115_200)]
    baud: u32,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    // --8<-- [start:port]
    let baud = BaudRate::new(args.baud);
    let device = Blinky::config(|c| c.uart_port(args.port.clone(), baud).no_ww_usb())
        .connect()
        .await?;
    // --8<-- [end:port]
    device.led_on().call().await?;
    device.led_off().call().await?;
    device.disconnect().asynch().await?;
    Ok(())
}
