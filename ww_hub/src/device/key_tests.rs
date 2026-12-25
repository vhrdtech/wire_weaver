//! Which device a key opens.

use super::*;
use wire_weaver_client::DeviceInfo;

fn board(usb: &str) -> DeviceInfo {
    let usb: UsbDevice = usb.parse().unwrap();
    DeviceInfo {
        location: String::new(),
        manufacturer: String::new(),
        product: String::new(),
        serials: usb.serial.iter().map(|s| s.as_str().to_owned()).collect(),
        user_label: String::new(),
        api: None,
        usb: Some(usb),
    }
}

/// A USB key opens the board it names: by serial number, by port without one, a holder's `:<iface>` ignored.
#[test]
fn usb_keys_name_one_board() {
    let opens = |key: &str, usb: &str| config_for(key).unwrap().matches(&board(usb));
    assert!(opens("usb:c0de:cafe:A1", "usb:c0de:cafe:A1"));
    assert!(opens("usb:c0de:cafe:A1:2", "usb:c0de:cafe:A1"));
    assert!(!opens("usb:c0de:cafe:A1", "usb:c0de:cafe:B2"));
    assert!(opens("usb:c0de:cafe@003-1.2", "usb:c0de:cafe@003-1.2"));
    assert!(opens("usb:c0de:cafe@003-1.2:2", "usb:c0de:cafe@003-1.2"));
    assert!(!opens("usb:c0de:cafe@003-1.2", "usb:c0de:cafe@003-1.3"));
    assert!(!opens("usb:c0de:cafe@003-1.2", "usb:c0de:beef@003-1.2"));
    // a key from before serial-less boards had a port: any board of the VID:PID
    assert!(opens("usb:c0de:cafe:", "usb:c0de:cafe@003-1.3"));
    assert!(config_for("usb:c0de").is_none());
}

/// A CAN key names a bus and a node id.
#[test]
fn can_keys_name_a_node() {
    assert!(config_for("can:can0:5").is_some());
    assert!(
        config_for("can:sim:bus:63").is_some(),
        "the bus name may hold a colon"
    );
    assert!(config_for("can:can0:64").is_none(), "not a node id");
    assert!(config_for("can:can0").is_none(), "no node");
}
