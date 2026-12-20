//! Connects to one of three made-up devices, to see the list without any hardware.

use anyhow::Result;
use wire_weaver_client::{DeviceInfo, Error, UsbDevice, UsbId, UsbPath};
use ww_connect_cli::ConnectUi;

fn device(serial: &str, label: &str, port: u8) -> DeviceInfo {
    DeviceInfo {
        location: format!("usb 003-{port}"),
        manufacturer: "Example".to_owned(),
        product: "Thermometer".to_owned(),
        serials: vec![serial.to_owned()],
        user_label: label.to_owned(),
        api: None,
        usb: Some(UsbDevice {
            id: UsbId::new(0xc0de, 0xcafe),
            serial: serial.parse().ok(),
            path: UsbPath::new("003", &[port]).ok(),
        }),
    }
}

/// Stands in for a client's connect: without a chosen device, all three match.
async fn connect(chosen: Option<DeviceInfo>) -> Result<String> {
    match chosen {
        Some(device) => Ok(device.serials.concat()),
        None => Err(Error::AmbiguousDeviceChoice(vec![
            device("A1", "kitchen", 1),
            device("B2", "garden", 2),
            device("C3", "", 3),
        ])
        .into()),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let serial = ConnectUi::new("-d", "THERMOMETER_DEVICE")
        .run(connect)
        .await?;
    println!("connected to {serial}");
    Ok(())
}
