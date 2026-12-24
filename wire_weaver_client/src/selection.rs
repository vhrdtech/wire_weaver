//! Which of the devices found a config means: the only one it matches, or the matching ones for a caller to choose
//! from.

use std::fmt::Write as _;

#[cfg(any(feature = "usb", feature = "rtt"))]
use crate::Error;
use crate::device_info::DeviceInfo;
use crate::untrusted::escape;

/// The only match with its transport's handle, or the devices that did not match.
#[cfg(any(feature = "usb", feature = "rtt"))]
pub(crate) type OnlyMatch<T> = Result<(T, DeviceInfo), Vec<DeviceInfo>>;

/// The only device of `found` that `matches`; several are an [Error::AmbiguousDeviceChoice] in the order found.
#[cfg(any(feature = "usb", feature = "rtt"))]
pub(crate) fn only_match<T>(
    found: impl IntoIterator<Item = (T, DeviceInfo)>,
    matches: impl Fn(&T, &DeviceInfo) -> bool,
) -> Result<OnlyMatch<T>, Error> {
    let (mut matching, unmatched): (Vec<_>, Vec<_>) = found
        .into_iter()
        .partition(|(handle, info)| matches(handle, info));
    match matching.pop() {
        None => Ok(Err(unmatched.into_iter().map(|(_, info)| info).collect())),
        Some(only) if matching.is_empty() => Ok(Ok(only)),
        Some(last) => {
            matching.push(last);
            Err(Error::AmbiguousDeviceChoice(
                matching.into_iter().map(|(_, info)| info).collect(),
            ))
        }
    }
}

/// One line per device, to choose one from: serial, label, API and version, USB path, in aligned columns.
///
/// A device without an API id shows its product string instead, a column no device fills is left out. Strings a
/// device sent are escaped ([crate::untrusted]).
pub fn choice_lines(devices: &[DeviceInfo]) -> Vec<String> {
    let rows: Vec<[String; 4]> = devices.iter().map(choice_columns).collect();
    let widths: [usize; 4] = std::array::from_fn(|column| {
        rows.iter()
            .map(|row| row[column].chars().count())
            .max()
            .unwrap_or_default()
    });
    rows.iter()
        .map(|row| {
            let mut line = String::new();
            for (text, width) in row.iter().zip(widths).filter(|(_, width)| *width > 0) {
                if !line.is_empty() {
                    line += "  ";
                }
                _ = write!(line, "{text:<width$}");
            }
            line.truncate(line.trim_end().len());
            line
        })
        .collect()
}

fn choice_columns(device: &DeviceInfo) -> [String; 4] {
    let serials: Vec<&str> = device
        .serials
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    let serial = match serials.is_empty() {
        true => "(no serial)".to_owned(),
        false => serials.join(", "),
    };
    let api = match &device.api {
        Some(api) => format!("{}@{}", api.gid, api.version),
        None => device.product.clone(),
    };
    let path = match device.usb.as_ref().and_then(|usb| usb.path.as_ref()) {
        Some(path) => format!("usb {path}"),
        None => device.location.clone(),
    };
    [serial, device.user_label.clone(), api, path].map(|text| escape(&text).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ApiInfo;
    use ww_usb_id::{UsbDevice, UsbId, UsbPath};

    fn device(serial: &str, label: &str, api: Option<(&str, &str)>, port: u8) -> DeviceInfo {
        DeviceInfo {
            location: format!("usb 3-1.{port} c0de:cafe"),
            manufacturer: "vhrd.tech".into(),
            product: "Test board".into(),
            serials: vec![serial.into()],
            user_label: label.into(),
            api: api.map(|(gid, version)| ApiInfo {
                gid: gid.into(),
                version: semver::Version::parse(version).unwrap(),
                signature: ww_version::ApiHashOwned { hash: vec![] },
                short_name: None,
                board: None,
            }),
            usb: Some(UsbDevice {
                id: UsbId::new(0xc0de, 0xcafe),
                serial: ww_usb_id::UsbSerial::new(serial).ok(),
                path: UsbPath::new("3", &[1, port]).ok(),
            }),
        }
    }

    #[test]
    fn lines_have_aligned_columns() {
        let devices = [
            device("E6614C311B", "left", Some(("keys_api", "0.3.0")), 2),
            device("E6", "", Some(("keys_api", "0.12.0")), 4),
            device("", "", None, 5),
        ];
        assert_eq!(
            choice_lines(&devices),
            [
                "E6614C311B   left  keys_api@0.3.0   usb 3-1.2",
                "E6                 keys_api@0.12.0  usb 3-1.4",
                "(no serial)        Test board       usb 3-1.5",
            ]
        );
    }

    #[test]
    fn lines_leave_an_empty_column_out() {
        let devices = [device("A1", "", Some(("keys_api", "0.3.0")), 2)];
        assert_eq!(choice_lines(&devices), ["A1  keys_api@0.3.0  usb 3-1.2"]);
    }

    #[test]
    fn lines_escape_what_a_device_sent() {
        let devices = [device("A1\n\x1b[2J", "", None, 2)];
        assert_eq!(
            choice_lines(&devices),
            ["A1\\n\\u{1b}[2J  Test board  usb 3-1.2"]
        );
    }

    #[cfg(feature = "usb")]
    mod usb {
        use super::*;
        use crate::ClientConfig;
        use ww_version::{FullVersionOwned, VersionOwned, WireVersion};

        /// What a generated client of `keys_api` looks for by default.
        fn keys_client() -> ClientConfig {
            let version = FullVersionOwned::new("keys_api".into(), VersionOwned::new(0, 3, 0));
            ClientConfig::new()
                .usb_id(UsbId::new(0xc0de, 0xcafe))
                .usb()
                .client_version(version, WireVersion::new(1, 0))
        }

        fn select(
            config: ClientConfig,
            devices: impl IntoIterator<Item = DeviceInfo>,
        ) -> Result<OnlyMatch<()>, Error> {
            let config = config.validate().unwrap();
            only_match(devices.into_iter().map(|d| ((), d)), |(), d| {
                config.selects_usb(d)
            })
        }

        fn ports(devices: &[DeviceInfo]) -> Vec<u8> {
            devices
                .iter()
                .map(|d| d.usb.as_ref().unwrap().path.as_ref().unwrap().ports()[1])
                .collect()
        }

        #[test]
        fn a_board_of_another_api_never_counts() {
            let boards = || {
                [
                    device("P1", "", Some(("dongle_api", "0.9.0")), 1),
                    device("K1", "", Some(("keys_api", "0.3.0")), 2),
                ]
            };
            let ((), found) = select(keys_client(), boards()).unwrap().unwrap();
            assert_eq!(found.serials, ["K1"]);

            // neither alone nor asked for by its serial
            let [dongle, _] = boards();
            let unmatched = select(keys_client(), [dongle]).unwrap().unwrap_err();
            assert_eq!(ports(&unmatched), [1]);
            let by_serial = select(keys_client().serial_eq("P1".into()), boards());
            assert_eq!(ports(&by_serial.unwrap().unwrap_err()), [1, 2]);
        }

        /// Link setup names both versions, "not found" would not.
        #[test]
        fn any_version_of_the_api_counts() {
            let old = device("K1", "", Some(("keys_api", "0.1.0")), 2);
            assert!(select(keys_client(), [old]).unwrap().is_ok());
        }

        #[test]
        fn a_board_without_an_api_id_counts_by_vid_pid() {
            let silent = || device("K1", "", None, 2);
            assert!(select(keys_client(), [silent()]).unwrap().is_ok());
            assert!(
                select(ClientConfig::new().usb(), [silent()])
                    .unwrap()
                    .is_err()
            );
        }

        #[test]
        fn a_dynamic_client_takes_any_api() {
            let dongle = device("P1", "", Some(("dongle_api", "0.9.0")), 1);
            let dynamic = ClientConfig::new().usb_id(UsbId::new(0xc0de, 0xcafe)).usb();
            assert!(select(dynamic, [dongle]).unwrap().is_ok());
        }

        #[test]
        fn several_are_listed_once_each_in_the_order_found() {
            let boards = [
                device("K1", "left", Some(("keys_api", "0.3.0")), 1),
                device("P1", "", Some(("dongle_api", "0.9.0")), 2),
                device("K2", "right", Some(("keys_api", "0.3.0")), 3),
                device("K3", "", Some(("keys_api", "0.2.0")), 4),
            ];
            let e = select(keys_client(), boards).unwrap_err();
            assert_eq!(
                e.to_string(),
                "3 devices match, only one can be used:\
                 \n  K1  left   keys_api@0.3.0  usb 3-1.1\
                 \n  K2  right  keys_api@0.3.0  usb 3-1.3\
                 \n  K3         keys_api@0.2.0  usb 3-1.4"
            );
        }

        /// Also when the boards have one serial, and when the config named one before.
        #[test]
        fn only_narrows_to_the_chosen_board() {
            let boards = [
                device("K1", "", Some(("keys_api", "0.3.0")), 1),
                device("K1", "", Some(("keys_api", "0.3.0")), 2),
            ];
            let config = keys_client()
                .serial_eq("K1".into())
                .usb_path(UsbPath::new("3", &[1, 1]).unwrap())
                .only(&boards[1]);
            let ((), found) = select(config, boards).unwrap().unwrap();
            assert_eq!(ports(&[found]), [2]);
        }

        #[test]
        fn not_found_names_the_api() {
            let config = keys_client().validate().unwrap();
            assert_eq!(
                config.describe_filters(),
                ["API = keys_api", "USB VID:PID = c0de:cafe"]
            );
        }
    }
}
