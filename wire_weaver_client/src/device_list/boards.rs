//! The entries of a list, one per board.

use std::collections::{BTreeMap, BTreeSet};

use super::{DeviceState, ListedDevice, Transport};

/// A board of a list with every way to reach it, see [boards].
#[derive(Clone, Debug, PartialEq)]
pub struct ListedBoard {
    /// The board's main entry: the one over USB if there is one, but a plugged-in one before an absent one.
    pub device: ListedDevice,
    /// The other entries of the same board, each with its own key and state.
    pub also: Vec<ListedDevice>,
}

/// `devices` with the entries of one board joined, in the order of the main entries.
///
/// A board on USB and on CAN buses has one serial number on all of them, by which its entries are found. Entries stay
/// apart when their serial number doesn't name one board: two USB devices have it, or two nodes of one bus.
pub fn boards(devices: Vec<ListedDevice>) -> Vec<ListedBoard> {
    let mut by_serial: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, device) in devices.iter().enumerate() {
        if let Some(serial) = board_serial(device) {
            by_serial.entry(serial).or_default().push(index);
        }
    }
    // the main entry each other one joins
    let mut joins: Vec<Option<usize>> = vec![None; devices.len()];
    for group in by_serial.values().filter(|g| is_one_board(&devices, g)) {
        let rank = |&&index: &&usize| {
            let device = &devices[index];
            let absent = device.state == DeviceState::Absent;
            (absent, device.transport == Transport::Can)
        };
        let Some(&main) = group.iter().min_by_key(rank) else {
            continue;
        };
        for &index in group.iter().filter(|&&index| index != main) {
            joins[index] = Some(main);
        }
    }
    let mut also: Vec<Vec<ListedDevice>> = vec![Vec::new(); devices.len()];
    let mut mains = Vec::new();
    for (index, device) in devices.into_iter().enumerate() {
        match joins[index] {
            Some(main) => also[main].push(device),
            None => mains.push((index, device)),
        }
    }
    mains
        .into_iter()
        .map(|(index, device)| ListedBoard {
            device,
            also: std::mem::take(&mut also[index]),
        })
        .collect()
}

/// The serial number of the board itself, in one case. A probe's is the probe's, not that of the board behind it.
fn board_serial(device: &ListedDevice) -> Option<String> {
    let of_board = matches!(
        device.transport,
        Transport::Usb | Transport::UsbSim | Transport::Can
    );
    let serial = device.info.serials.first().filter(|s| !s.is_empty())?;
    of_board.then(|| serial.to_ascii_uppercase())
}

/// Whether the entries of `group`, which share a serial number, can be one board: it has one USB device at most, and
/// one node on each bus.
fn is_one_board(devices: &[ListedDevice], group: &[usize]) -> bool {
    let mut places = BTreeSet::new();
    group.iter().all(|&index| {
        let device = &devices[index];
        places.insert(match device.transport {
            // `can:<bus>:<node>`, where the bus can have a `:` of its own
            Transport::Can => device.key.rsplit_once(':').map(|(bus, _)| bus),
            _ => None,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::super::sources::entry;
    use super::*;

    const SERIAL: &str = "1E0038000A50315448313520";

    fn device(key: &str, serial: &str) -> ListedDevice {
        let mut device = entry(key.to_owned());
        device.info.serials = vec![serial.to_owned()];
        device
    }

    /// The keys of each board, the main one first.
    fn keys(devices: Vec<ListedDevice>) -> Vec<Vec<String>> {
        let of_board = |board: ListedBoard| {
            let entries = std::iter::once(board.device).chain(board.also);
            entries.map(|d| d.key).collect()
        };
        boards(devices).into_iter().map(of_board).collect()
    }

    #[test]
    fn a_board_on_usb_and_can_is_one() {
        let usb = format!("usb:c0de:cafe:{SERIAL}");
        let devices = vec![
            device("can:can0:3", &SERIAL.to_lowercase()),
            device("can:can0:4", "1E0038000A50315448313521"),
            device("can:ww_can:0B13@1M:3", SERIAL),
            device(&usb, SERIAL),
        ];
        assert_eq!(
            keys(devices),
            [
                vec!["can:can0:4"],
                vec![usb.as_str(), "can:can0:3", "can:ww_can:0B13@1M:3"],
            ]
        );
    }

    /// A USB device the hub remembers doesn't hide the node that is there.
    #[test]
    fn an_absent_entry_is_not_the_main_one() {
        let mut usb = device("usb:c0de:cafe:A1", "A1");
        usb.state = DeviceState::Absent;
        let can = device("can:can0:3", "A1");
        assert_eq!(keys(vec![usb, can]), [["can:can0:3", "usb:c0de:cafe:A1"]]);
    }

    #[test]
    fn a_serial_of_several_boards_joins_nothing() {
        let two_nodes = vec![
            device("can:can0:3", "1"),
            device("can:can0:4", "1"),
            device("usb:c0de:cafe:1", "1"),
        ];
        assert_eq!(keys(two_nodes).len(), 3);
        let two_devices = vec![
            device("can:can0:3", "1"),
            device("usb:c0de:cafe:1", "1"),
            device("usb:c0de:beef:1", "1"),
        ];
        assert_eq!(keys(two_devices).len(), 3);
    }

    #[test]
    fn no_serial_or_a_probes_joins_nothing() {
        let devices = vec![
            device("can:can0:3", ""),
            device("usb:c0de:cafe@3-1", ""),
            device("rtt:A1", "A1"),
            device("usb:c0de:cafe:A1", "A1"),
        ];
        assert_eq!(keys(devices).len(), 4);
    }
}
