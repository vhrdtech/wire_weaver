use super::*;

fn setting(key: &'static str, value: &str, source: Source) -> Setting {
    Setting {
        key,
        value: value.into(),
        source,
    }
}

fn file() -> Source {
    Source::File(PathBuf::from("/work/board/ww.toml"))
}

#[test]
fn usb_filters_from_ww_toml_are_left_out_under_rtt() {
    let settings = [
        setting("rtt", "STM32G0B1RETx", Source::Flag),
        setting("serial", "0B1", file()),
        setting("api", "g0b1re_api", file()),
    ];
    let (used, unused) = split_by_transport(&settings).unwrap();
    let used: Vec<_> = used.iter().map(|s| s.key).collect();
    let unused: Vec<_> = unused.iter().map(|s| s.key).collect();
    assert_eq!(used, ["rtt", "api"]);
    assert_eq!(unused, ["serial"]);
}

#[test]
fn usb_filters_as_strong_as_rtt_are_an_error() {
    for source in [Source::Flag, Source::Env] {
        let settings = [
            setting("rtt", "STM32G0B1RETx", Source::Env),
            setting("label", "bench", source),
        ];
        let e = split_by_transport(&settings).unwrap_err().to_string();
        assert!(e.contains("selects a USB device"), "{e}");
    }
    // both in ww.toml: the file contradicts itself
    let settings = [
        setting("rtt", "STM32G0B1RETx", file()),
        setting("vid_pid", "c0de:cafe", file()),
    ];
    assert!(split_by_transport(&settings).is_err());
}

#[test]
fn probe_settings_need_rtt() {
    for key in PROBE_KEYS {
        let e = split_by_transport(&[setting(key, "1", Source::Flag)])
            .unwrap_err()
            .to_string();
        assert!(e.contains("needs rtt"), "{e}");
    }
    let usb = [setting("serial", "0B1", Source::Flag)];
    assert_eq!(split_by_transport(&usb).unwrap().0.len(), 1);
    // the ELF counters and report decode with
    let elf = [setting("elf", "fw.elf", Source::Flag)];
    assert_eq!(split_by_transport(&elf).unwrap().0.len(), 1);
    let config = format!("{:?}", client_config(&elf).unwrap());
    assert!(!config.contains("Elf"), "{config}");
}

#[test]
fn probe_filter_forms() {
    let parse = |s| ProbeFilter::parse(s).unwrap();
    assert_eq!(
        parse("066DFF"),
        ProbeFilter {
            vid_pid: None,
            serial: Some("066DFF".into())
        }
    );
    assert_eq!(
        parse("0483:374b"),
        ProbeFilter {
            vid_pid: Some(UsbId::new(0x0483, 0x374b)),
            serial: None
        }
    );
    assert_eq!(
        parse("0483:374b:066DFF"),
        ProbeFilter {
            vid_pid: Some(UsbId::new(0x0483, 0x374b)),
            serial: Some("066DFF".into())
        }
    );
    assert!(ProbeFilter::parse("0483:xyz").is_err());

    let stlink = wire_weaver_client::ProbeInfo {
        vid: 0x0483,
        pid: 0x374b,
        serial: Some("066DFF485671".into()),
        name: "STLink V2-1".into(),
    };
    assert!(parse("066dff").matches(&stlink));
    assert!(parse("0483:374b").matches(&stlink));
    assert!(!parse("0483:374e").matches(&stlink));
    assert!(!parse("0483:374b:1234").matches(&stlink));
}

/// `--usb-path 3-1.2` finds a board on Linux bus `003`, as nusb names it; a Windows location path compares
/// exactly.
#[test]
fn usb_path_bus_of_digits_compares_as_a_number() {
    let board = |bus: &str| wire_weaver_client::DeviceInfo {
        location: String::new(),
        manufacturer: String::new(),
        product: String::new(),
        serials: vec![],
        user_label: String::new(),
        api: None,
        usb: Some(wire_weaver_client::UsbDevice {
            id: UsbId::new(0xc0de, 0xcafe),
            serial: None,
            path: wire_weaver_client::UsbPath::new(bus, &[1, 2]).ok(),
        }),
    };
    let finds = |flag: &str, bus: &str| {
        client_config(&[setting("usb_path", flag, Source::Flag)])
            .unwrap()
            .matches(&board(bus))
    };
    assert!(finds("3-1.2", "003"));
    assert!(finds("003-1.2", "3"));
    assert!(finds("0-1.2", "000"));
    assert!(!finds("3-1.2", "033"));
    assert!(!finds("3-1.3", "003"));
    let windows = "PCIROOT(0)#PCI(0103)#PCI(0000)#USBROOT(0)";
    assert!(finds(&format!("{windows}-1.2"), windows));
    assert!(!finds(
        &format!("{windows}-1.2"),
        "PCIROOT(0)#PCI(0103)#PCI(0000)#USBROOT(1)"
    ));
    assert!(!finds(
        "pciroot(0)#pci(0103)#pci(0000)#usbroot(0)-1.2",
        windows
    ));
}

/// `--vid-pid` and `--usb-path` read `ww_usb_id`'s text; a wrong value says the form it wants.
#[test]
fn usb_flags_take_ww_usb_id_text() {
    let config = |key, value| client_config(&[setting(key, value, Source::Flag)]);
    let id = format!("{:?}", config("vid_pid", "0xC0DE:cafe").unwrap());
    assert!(
        id.contains("UsbId(UsbId { vid: 49374, pid: 51966 })"),
        "{id}"
    );
    let path = format!("{:?}", config("usb_path", "003-1.2").unwrap());
    assert!(path.contains("UsbPath("), "{path}");
    for (key, value, wants) in [
        ("vid_pid", "c0de", "VID:PID"),
        ("vid_pid", "c0de:cafe0", "VID:PID"),
        ("usb_path", "3", "BUS-PORTS"),
        ("usb_path", "3-1.256", "port chain"),
    ] {
        let e = format!("{:#}", config(key, value).unwrap_err());
        assert!(e.contains(wants), "{key} {value}: {e}");
    }
}

#[test]
fn elf_from_ww_toml_is_relative_to_it() {
    let from_file = setting("elf", "target/fw.elf", file());
    assert_eq!(
        elf_path(&from_file),
        PathBuf::from("/work/board/target/fw.elf")
    );
    let from_flag = setting("elf", "target/fw.elf", Source::Flag);
    assert_eq!(elf_path(&from_flag), PathBuf::from("target/fw.elf"));
    let absolute = setting("elf", "/fw.elf", file());
    assert_eq!(elf_path(&absolute), PathBuf::from("/fw.elf"));
}

/// Device filters first, then RTT, then the probe's filters: the order `ClientConfig::rtt` reads them in.
#[test]
fn rtt_config_order() {
    let settings = [
        setting("api", "g0b1re_api", file()),
        setting("rtt", "STM32G0B1RETx", Source::Flag),
        setting("probe", "0483:374b:066D", Source::Flag),
        setting("elf", "fw.elf", Source::Flag),
        setting("probe_speed_khz", "4000", Source::Env),
        setting("timeout_ms", "500", Source::Flag),
    ];
    let config = format!("{:?}", client_config(&settings).unwrap());
    let at = |needle: &str| {
        config
            .find(needle)
            .unwrap_or_else(|| panic!("{needle} in {config}"))
    };
    assert!(at("ImplementsApi") < at("Rtt {"));
    assert!(at("speed_hz: Some(4000000)") > at("Rtt {"));
    assert!(at("UsbId") > at("Rtt {"));
    assert!(at("SerialContains") > at("UsbId"));
    assert!(at("Elf(\"fw.elf\")") > at("SerialContains"));
    assert!(!config.contains("Usb,") && !config.contains("Usb]"));

    let zero = [
        setting("rtt", "STM32G0B1RETx", Source::Flag),
        setting("probe_speed_khz", "0", Source::Flag),
    ];
    assert!(client_config(&zero).is_err());
}

#[test]
fn unknown_chip_names_similar_ones() {
    assert!(check_chip("STM32G0B1RETx").is_ok());
    assert!(check_chip("stm32g0b1re").is_ok());
    let e = check_chip("STM32G0B1REZZ").unwrap_err().to_string();
    assert!(e.contains("did you mean: STM32G0B1RE"), "{e}");
    let e = check_chip("STM32").unwrap_err().to_string();
    assert!(e.contains("start like it"), "{e}");
    let e = check_chip("nosuchchip").unwrap_err().to_string();
    assert!(e.contains("doesn't know"), "{e}");
}

#[test]
fn usb_config_without_rtt() {
    let config = format!(
        "{:?}",
        client_config(&[setting("serial", "0B1", Source::Flag)]).unwrap()
    );
    assert!(config.contains("Usb"), "{config}");
    assert!(!config.contains("Rtt"), "{config}");
}

#[test]
fn websocket_config_leaves_usb_out() {
    let settings = [
        setting("websocket", "ws://127.0.0.1:8080/ww", Source::Flag),
        setting("serial", "0B1", file()),
        setting("timeout_ms", "500", Source::Flag),
    ];
    let (used, unused) = split_by_transport(&settings).unwrap();
    let unused: Vec<_> = unused.iter().map(|s| s.key).collect();
    assert_eq!(unused, ["serial"]);
    let config = format!("{:?}", client_config(&used).unwrap());
    assert!(
        config.contains(r#"pieces: [WebSocketUrl { urls: ["ws://127.0.0.1:8080/ww"] }, NoWwUsb]"#),
        "{config}"
    );

    let label = [
        setting("websocket", "ws://127.0.0.1:8080/ww", Source::Env),
        setting("label", "bench", Source::Flag),
    ];
    let e = split_by_transport(&label).unwrap_err().to_string();
    assert!(e.contains("selects a USB device"), "{e}");

    let both = [
        setting("websocket", "ws://127.0.0.1:8080/ww", Source::Flag),
        setting("rtt", "STM32G0B1RETx", file()),
    ];
    let e = split_by_transport(&both).unwrap_err().to_string();
    assert!(e.contains("both pick how to connect"), "{e}");

    for url in ["http://127.0.0.1/ww", "wss://host/ww", "ws://"] {
        let bad = [setting("websocket", url, Source::Flag)];
        assert!(client_config(&bad).is_err(), "{url}");
    }
}

/// Over RTT `api` is checked on the device once connected, over USB it picked the device already.
#[test]
fn api_checked_after_connecting_over_rtt() {
    use wire_weaver_client::ww_version::{FullVersionOwned, VersionOwned};
    let selection = |rtt: bool| {
        let mut settings = vec![setting("api", "g0b1re_api@^0.2", file())];
        if rtt {
            settings.push(setting("rtt", "STM32G0B1RETx", Source::Flag));
        }
        Selection {
            client_config: client_config(&settings).unwrap(),
            settings,
            unused: vec![],
            file: None,
            explicit_file: None,
        }
    };
    let served =
        |name: &str, minor| FullVersionOwned::new(name.into(), VersionOwned::new(0, minor, 1));
    let rtt = selection(true);
    assert!(rtt.check_connected(&served("g0b1re_api", 2)).is_ok());
    let e = rtt
        .check_connected(&served("g0b1re_api", 3))
        .unwrap_err()
        .to_string();
    assert!(e.contains("serves g0b1re_api 0.3.1"), "{e}");
    assert!(rtt.check_connected(&served("other_api", 2)).is_err());
    assert!(
        selection(false)
            .check_connected(&served("other_api", 2))
            .is_ok()
    );
}

/// `--can BUS:NODE` connects to that node alone: USB filters from ww.toml are left out, the bus name keeps its own
/// `:`, and the node id is checked.
#[test]
fn can_config_leaves_usb_out() {
    let settings = [
        setting("can", "gs_usb:0035003A#1@1M:16", Source::Flag),
        setting("serial", "0B1", file()),
    ];
    let (used, unused) = split_by_transport(&settings).unwrap();
    let unused: Vec<_> = unused.iter().map(|s| s.key).collect();
    assert_eq!(unused, ["serial"]);
    let config = format!("{:?}", client_config(&used).unwrap());
    assert!(
        config.contains(r#"Can { bus: "gs_usb:0035003A#1@1M", node: CanNodeId(16) }, NoWwUsb"#),
        "{config}"
    );

    let label = [
        setting("can", "ww_can@1M:16", Source::Env),
        setting("label", "bench", Source::Flag),
    ];
    let e = split_by_transport(&label).unwrap_err().to_string();
    assert!(e.contains("connects to that node alone"), "{e}");

    let both = [
        setting("can", "can0:3", Source::Flag),
        setting("websocket", "ws://127.0.0.1:8080/ww", file()),
    ];
    let e = split_by_transport(&both).unwrap_err().to_string();
    assert!(e.contains("both pick how to connect"), "{e}");

    // a bus alone is `ww list --can BUS`'s: the selection takes it, connecting refuses it
    for bad in ["ww_can@1M", ":16", "can0:0", "can0:64", "can0:x"] {
        let settings = vec![setting("can", bad, Source::Flag)];
        let selection = Selection {
            client_config: client_config(&settings).unwrap(),
            settings,
            unused: vec![],
            file: None,
            explicit_file: None,
        };
        assert_eq!(selection.can_bus(), Some((bad, None)));
        assert_eq!(selection.can(), None);
        let e = format!("{:#}", selection.check_connectable().unwrap_err());
        assert!(e.contains(bad), "{bad}: {e}");
        assert!(selection.list_hint().contains("ww list --can BUS"));
        assert!(!e.contains("feature"), "{bad}: {e}");
    }
    let e = format!("{:#}", parse_can("can0:64").unwrap_err());
    assert!(e.contains("1 to 63"), "{e}");
}

/// A value without a node: the nodes of a bus that exists are named, else the buses are listed.
#[test]
fn a_can_value_without_a_node_says_where_to_look() {
    use wire_weaver_client::can::{AdapterList, AdapterRate, AdapterState, CanAdapter};
    let adapter = CanAdapter::new(
        "ww_can:0B135A01",
        AdapterRate::InName,
        AdapterState::Opens("free".into()),
    );
    let list = AdapterList::from_iter([adapter]);
    let text = |value: &str| no_node(value, &parse_can(value).unwrap_err(), &list);
    for (value, expected) in [
        (
            "ww_can:0B135A01@1M",
            "'ww list --can ww_can:0B135A01@1M' shows the nodes",
        ),
        (
            "ww_can:0B135A01@1M:99",
            "'ww list --can ww_can:0B135A01@1M' shows the nodes",
        ),
        ("0", "try 'ww_can:0B135A01@1M:NODE'\nCAN buses of this PC:"),
    ] {
        let text = text(value);
        assert!(text.contains(expected), "{value}: {text}");
    }
    assert!(!text("").contains("try"), "{}", text(""));
}

/// Over CAN `api` is checked on the node once connected, and the error names the node.
#[test]
fn api_checked_after_connecting_over_can() {
    use wire_weaver_client::ww_version::{FullVersionOwned, VersionOwned};
    let settings = vec![
        setting("api", "b135b_api@^0.2", file()),
        setting("can", "ww_can@1M:16", Source::Flag),
    ];
    let selection = Selection {
        client_config: client_config(&settings).unwrap(),
        settings,
        unused: vec![],
        file: None,
        explicit_file: None,
    };
    assert_eq!(selection.can_key().as_deref(), Some("can:ww_can@1M:16"));
    assert!(selection.check_connectable().is_ok());
    let node = wire_weaver_client::can::CanNodeId::new(16);
    assert_eq!(selection.can_bus(), Some(("ww_can@1M", node)));
    let served = FullVersionOwned::new("other_api".into(), VersionOwned::new(0, 2, 0));
    let e = selection.check_connected(&served).unwrap_err().to_string();
    assert!(e.contains("16 on ww_can@1M serves other_api"), "{e}");
    assert!(selection.list_hint().contains("ww list --can BUS"));
}

#[test]
fn a_key_is_told_from_a_serial_number() {
    for key in [
        "ipc:/run/d.sock",
        "usbsim:/run/d.sock",
        "usb:c0de:cafe:A1",
        "can:can0:3",
    ] {
        assert!(is_device_key(key), "{key}");
    }
    for serial in ["0B135A01", "AA:BB", "ipc"] {
        assert!(!is_device_key(serial), "{serial}");
    }
}

#[test]
fn a_hub_key_connects_through_the_hub_and_leaves_usb_filters_out() {
    let settings = [
        setting("serial", "ipc:/run/d.sock", Source::Flag),
        setting("label", "bench", file()),
    ];
    let (used, unused) = split_by_transport(&settings).unwrap();
    assert_eq!(unused.iter().map(|s| s.key).collect::<Vec<_>>(), ["label"]);
    let config = format!("{:?}", client_config(&used).unwrap());
    assert!(config.contains("HubDevice"), "{config}");
    assert!(!config.contains("Usb"), "{config}");
    // as strong a filter is a contradiction
    let settings = [
        setting("serial", "ipc:/run/d.sock", Source::Flag),
        setting("label", "bench", Source::Flag),
    ];
    let e = split_by_transport(&settings).unwrap_err().to_string();
    assert!(e.contains("names one device by its key"), "{e}");
}

#[test]
fn a_usb_key_filters_by_its_parts() {
    for key in [
        "usb:c0de:cafe:A1",
        "usb:c0de:cafe:A1:0",
        "usb:c0de:cafe@3-1.2",
    ] {
        let config = client_config(&[setting("serial", key, Source::Flag)]).unwrap();
        let config = format!("{config:?}");
        assert!(!config.contains("HubDevice"), "{key}: {config}");
        assert!(!config.contains("SerialContains"), "{key}: {config}");
    }
    assert!(client_config(&[setting("serial", "usb:zz", Source::Flag)]).is_err());
}
