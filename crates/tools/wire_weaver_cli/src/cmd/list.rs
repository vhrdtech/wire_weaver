use crate::device::Selection;
use crate::registry::{BoxFuture, CommandDef, Connection, GlobalFlags, Ran, Run};
use crate::untrusted::{Untrusted, escape};
use anyhow::{Result, anyhow, bail};
use clap::{Args, FromArgMatches};
use std::time::Duration;
use tracing::level_filters::LevelFilter;
use wire_weaver_client::can::discovery::{
    self, Heard, HeardNode, Member, NodeId, NodeInfoOwned, OtherHost,
};
use wire_weaver_client::can::{
    AdapterList, AdapterRate, AdapterState, CanAdapter, CanBus, CanNodeId, UnknownBus,
};
use wire_weaver_client::device_list::{
    DeviceList, DeviceState, ListedBoard, ListedDevice, Reach, boards,
};
use wire_weaver_client::holders::Holder;
use wire_weaver_client::{DeviceInfo, product_by_hash};

#[derive(Args)]
pub(crate) struct ListArgs {
    /// Also list USB devices not reporting a WireWeaver API id
    #[arg(short, long)]
    all: bool,

    /// One device per line, without table formatting
    #[arg(long)]
    plain: bool,

    /// Only what this PC finds itself (USB, holders' lock files), without asking a running hub
    #[arg(long)]
    direct: bool,

    /// List debug probes for --rtt (also when --rtt is given), with who holds each
    #[arg(long)]
    probes: bool,

    /// With --can BUS: how long to listen for the nodes' heartbeats, each sends one a second
    #[arg(long, value_name = "MS", default_value_t = 1500, value_parser = clap::value_parser!(u64).range(LISTEN_MS_MIN..=LISTEN_MS_MAX))]
    listen_ms: u64,

    /// With --can BUS: then send one roll call to every node (a node info read) to show product, serial and firmware
    #[arg(long)]
    roll_call: bool,
}

/// Shortest `--listen-ms`: less misses nodes that send a heartbeat each second.
pub(crate) const LISTEN_MS_MIN: u64 = 100;

/// Longest `--listen-ms`: the longest heartbeat period (65 s) and a half.
pub(crate) const LISTEN_MS_MAX: u64 = 100_000;

pub(crate) async fn list(args: ListArgs, selection: &Selection) -> Result<()> {
    if let Some(url) = selection.websocket() {
        bail!(
            "`ww list` finds USB devices and debug probes; --websocket {url} names one device already"
        );
    }
    if let Some(("", None)) = selection.can_bus() {
        list_can_buses(args.plain, &wire_weaver_client::can::list_adapters().await);
        return Ok(());
    }
    if let Some((bus, node)) = selection.can_bus() {
        return list_can(&args, bus, node).await;
    }
    if args.probes || selection.rtt().is_some() {
        return list_probes(args.plain);
    }
    if !args.direct {
        crate::cmd::hub::warn_older_hub().await;
    }
    // probes have their own view (`--probes`): no API before connecting
    let mut sources = DeviceList::new().no_rtt();
    if args.direct {
        sources = sources.no_hub();
    }
    if args.all {
        sources = sources.all_usb();
    }
    let config = selection.client_config();
    let mut devices = boards(sources.list().await?);
    let key = selection.hub_only_key();
    devices.retain(|b| {
        let mut entries = std::iter::once(&b.device).chain(&b.also);
        entries.any(|d| key.is_none_or(|key| d.key == key) && config.matches(&d.info))
    });
    devices.sort_by(|a, b| a.device.info.location.cmp(&b.device.info.location));

    if selection.uses_file() {
        eprintln!("Filtering by {selection}, use --no-config to ignore ww.toml");
    }
    if devices.is_empty() {
        match key {
            Some(key) => eprintln!("No device with key {} found", escape(key)),
            None => eprintln!("No matching devices found"),
        }
        return Ok(());
    }
    if args.plain {
        for device in &devices {
            println!("{}", plain_line(device));
        }
    } else {
        print_table(&devices);
    }
    Ok(())
}

/// The CAN buses of this PC (`ww list --can`), each with the name that opens it; what the names mean goes to stderr.
fn list_can_buses(plain: bool, list: &AdapterList) {
    for failed in &list.failed {
        eprintln!("warning: not listed, {}", escape(failed));
    }
    if list.adapters.is_empty() {
        eprintln!(
            "No CAN buses found: plug in a USB CAN adapter or a board serving ww_can_bus, or set up a SocketCAN \
             interface"
        );
        return;
    }
    let rows = bus_rows(list);
    if plain {
        for [bus, short, state, rate, product, label] in rows {
            println!(
                "{bus} short={short} state=\"{state}\" bit_rate={rate} product=\"{product}\" label=\"{label}\""
            );
        }
    } else {
        let header = ["BUS", "SHORT", "STATE", "BIT RATE", "PRODUCT", "LABEL"];
        crate::cmd::hub::print_table(&header, rows.into_iter().map(Vec::from).collect());
    }
    for line in bus_notes(list) {
        eprintln!("{line}");
    }
}

/// One row per CAN bus: name, shorter name, state, bit rate, product, label.
fn bus_rows(list: &AdapterList) -> Vec<[String; 6]> {
    let or_dash = |text: &str| match text {
        "" => "-".to_owned(),
        text => escape(text).into_owned(),
    };
    let row = |a: &CanAdapter| {
        let rate = match a.rate {
            AdapterRate::InName => "in the name".to_owned(),
            AdapterRate::OfInterface(_) => a.rate.text().unwrap_or_else(|| "-".to_owned()),
        };
        let short = a.short.as_deref().map(|short| a.typed(short));
        [
            escape(&a.typed(&a.name)).into_owned(),
            or_dash(&short.unwrap_or_default()),
            escape(a.state.text()).into_owned(),
            rate,
            or_dash(&a.product),
            escape(&a.label).into_owned(),
        ]
    };
    list.adapters.iter().map(row).collect()
}

/// What to know to type a name of `list`, with a command that works as it is.
fn bus_notes(list: &AdapterList) -> Vec<String> {
    let usable = || {
        let opens = |a: &&CanAdapter| matches!(a.state, AdapterState::Opens(_));
        list.adapters.iter().filter(opens)
    };
    let mut notes = vec![];
    if list.adapters.iter().any(|a| a.rate == AdapterRate::InName) {
        notes.push(AdapterList::RATE_HELP.to_owned());
    }
    if usable().any(|a| a.more_channels) {
        notes.push("#1 before the @ is the second channel of an adapter that has one".to_owned());
    }
    if let Some(a) = usable().next() {
        notes.push(format!(
            "The nodes of a bus: ww list --can {}",
            shell_word(&a.example())
        ));
    }
    notes
}

/// `word` as a shell takes it: quoted when it has more than plain characters, so a label with a space works too.
fn shell_word(word: &str) -> String {
    let word = escape(word);
    let plain = |c: char| c.is_alphanumeric() || "_-:@./".contains(c);
    if word.chars().all(plain) {
        word.into_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// Opens the CAN bus `bus`, named as `--can` takes it, through the hub when one runs (CBUS-22). An unknown name is
/// an error that lists the buses there are.
pub(crate) async fn open_can(bus: &str) -> Result<CanBus> {
    CanBus::open_shared(bus).await.map_err(|e| {
        // it names the bus and lists the others
        if e.is::<UnknownBus>() {
            e
        } else {
            e.context(format!("opening the CAN bus {}", escape(bus)))
        }
    })
}

/// Tells on stderr what doesn't fit on the bus, and the other hosts on it.
pub(crate) fn warn_heard(heard: &Heard) {
    for line in heard_lines(heard) {
        eprintln!("{line}");
    }
}

/// The node ids two of a bus have, the boards that are silent, and the other hosts with what they do.
fn heard_lines(heard: &Heard) -> Vec<String> {
    let mut lines = Vec::new();
    for (id, [a, b]) in &heard.conflicts {
        lines.push(format!(
            "warning: two boards answered as node {}: {} and {}",
            id.0.0,
            hex::encode(a.0),
            hex::encode(b.0)
        ));
    }
    for board in &heard.silent {
        lines.push(format!(
            "warning: board {} is silent, another board uses its fixed node id {}",
            hex::encode(board.unique_id.0),
            board.node.0.0
        ));
    }
    let hosts = &heard.hosts;
    for (index, host) in hosts.iter().enumerate() {
        let node = host.node.0.0;
        // each pair once
        let mut before = hosts[..index].iter();
        if before.any(|other| other.node == host.node) {
            lines.push(format!("warning: two hosts have the node id {node}"));
        }
        let mut online = heard.nodes.iter().filter(|heard| heard.member.online);
        if online.any(|heard| heard.member.node == host.node) {
            lines.push(format!(
                "warning: a host and a board have the node id {node}"
            ));
        }
        lines.push(format!("note: {}", host_text(host)));
    }
    let allocators: Vec<String> = hosts
        .iter()
        .filter(|host| host.allocator)
        .map(|host| host.node.0.0.to_string())
        .collect();
    if allocators.len() > 1 {
        lines.push(format!(
            "warning: {} hosts hand out node ids, one should: nodes {}",
            allocators.len(),
            allocators.join(", ")
        ));
    }
    if let Some((from, to)) = heard.moved {
        lines.push(format!("note: {}", moved_text(from, to)));
    }
    lines
}

/// `another host is on this bus as node 63: it hands out the node ids and gives the time`.
pub(crate) fn host_text(host: &OtherHost) -> String {
    let does = match (host.allocator, host.time_leader) {
        (true, true) => "it hands out the node ids and gives the time",
        (true, false) => "it hands out the node ids",
        (false, true) => "it gives the time",
        (false, false) if host.starting => "it has just started",
        (false, false) => "it neither hands out node ids nor gives the time",
    };
    format!(
        "another host is on this bus as node {}: {does}",
        host.node.0.0
    )
}

/// Why this PC has another node id on the bus than before.
pub(crate) fn moved_text(from: NodeId, to: NodeId) -> String {
    format!(
        "node id {} is taken by another host or a board: this PC is node {} now",
        from.0.0, to.0.0
    )
}

/// Fails with the reason when the bus closed while it was listened to: call it once what was heard is printed.
pub(crate) fn heard_to_the_end(heard: &Heard) -> Result<()> {
    match &heard.closed {
        Some(reason) => Err(anyhow!("{}", escape(reason))),
        None => Ok(()),
    }
}

/// The nodes of the CAN bus `bus` (only `node` when given), heard for `--listen-ms`; with `--roll-call` their node
/// info too. Sends nothing without `--roll-call`.
async fn list_can(args: &ListArgs, bus: &str, node: Option<CanNodeId>) -> Result<()> {
    let opened = open_can(bus).await?;
    let window = Duration::from_millis(args.listen_ms);
    let heard = discovery::listen(&opened, window, args.roll_call).await;
    warn_heard(&heard);
    let resolver = ww_snapshots::Resolver::global();
    let rows: Vec<[String; 6]> = heard
        .nodes
        .iter()
        .filter(|n| node.is_none_or(|node| n.member.node.0.0 == u32::from(node.get())))
        .map(|n| can_row(n, |hash| product_by_hash(resolver, hash)))
        .collect();
    if rows.is_empty() {
        heard_to_the_end(&heard)?;
        let what = node.map_or_else(
            || "No nodes".to_owned(),
            |node| format!("Node {} not", node.get()),
        );
        eprintln!("{what} heard on {bus} in {} ms", args.listen_ms);
        return Ok(());
    }
    if args.plain {
        for r in rows {
            println!(
                "{} state=\"{}\" uptime={} product=\"{}\" serial={} firmware={}",
                r[0], r[1], r[2], r[3], r[4], r[5]
            );
        }
    } else {
        let header = ["NODE", "STATE", "UPTIME", "PRODUCT", "SERIAL", "FIRMWARE"];
        crate::cmd::hub::print_table(&header, rows.into_iter().map(Vec::from).collect());
    }
    heard_to_the_end(&heard)?;
    if !args.roll_call {
        eprintln!("Heard only; --roll-call reads each node's product, serial and firmware");
    }
    Ok(())
}

/// One row of `ww list --can`: the heartbeat's fields, and the node info's when it answered a roll call. `product`
/// names an API by its hash without doc strings.
fn can_row(n: &HeardNode, product: impl Fn(&[u8]) -> Option<String>) -> [String; 6] {
    let m = &n.member;
    let (product, serial, firmware) = match &n.info {
        Some(info) => (
            product_text(info, product),
            escape(&info.serial_text()).into_owned(),
            firmware_text(info),
        ),
        None => (
            // the hash's first two bytes, in the order `ww introspect` prints them
            format!(
                "API {}..",
                hex::encode(m.heartbeat.api_hash.0.to_le_bytes())
            ),
            format!("{:04x}.. (uid hash)", m.heartbeat.uid_hash.0),
            "-".to_owned(),
        ),
    };
    [
        m.node.0.0.to_string(),
        member_state_text(m),
        uptime_text(m.uptime.get()),
        product,
        serial,
        firmware,
    ]
}

/// `operational, nominal`: a node's mode and health, or `offline`.
pub(crate) fn member_state_text(member: &Member) -> String {
    if !member.online {
        return "offline".to_owned();
    }
    let heartbeat = &member.heartbeat;
    format!("{:?}, {:?}", heartbeat.mode, heartbeat.health).to_lowercase()
}

/// The product of a node, by the name `product` has for its API hash, else that hash.
pub(crate) fn product_text(
    info: &NodeInfoOwned,
    product: impl Fn(&[u8]) -> Option<String>,
) -> String {
    let hash = &info.api_hash.hash;
    product(hash).map_or_else(
        || format!("unknown API {}", hex::encode(hash)),
        |product| escape(&product).into_owned(),
    )
}

/// The firmware version of a node, `1.2.3`.
pub(crate) fn firmware_text(info: &NodeInfoOwned) -> String {
    let version = &info.firmware;
    format!(
        "{}.{}.{}",
        version.major.0, version.minor.0, version.patch.0
    )
}

/// `3d 4h`, `2h 5m`, `5m 12s`, `12s`.
pub(crate) fn uptime_text(seconds: u64) -> String {
    let (d, h, m, s) = (
        seconds / 86_400,
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60,
    );
    match (d, h, m) {
        (0, 0, 0) => format!("{s}s"),
        (0, 0, _) => format!("{m}m {s}s"),
        (0, _, _) => format!("{h}h {m}m"),
        _ => format!("{d}d {h}h"),
    }
}

/// Debug probes, with the WireWeaver program holding each (from the lock files: `rtt:<probe serial>:<chip>`).
fn list_probes(plain: bool) -> Result<()> {
    let probes = wire_weaver_client::list_probes();
    if probes.is_empty() {
        eprintln!("No debug probes found");
        return Ok(());
    }
    let held = wire_weaver_client::holders::list();
    let rows: Vec<Vec<String>> = probes
        .iter()
        .map(|p| {
            let serial = p.serial.as_deref().unwrap_or_default();
            let prefix = format!("rtt:{serial}:");
            let state = held
                .iter()
                .find(|(key, _)| key.starts_with(&prefix))
                .map(|(key, h)| {
                    format!(
                        "held by {} (pid {}) for {}",
                        escape(&h.program),
                        h.pid,
                        escape(&key[prefix.len()..])
                    )
                })
                .unwrap_or_else(|| "free".into());
            vec![
                escape(&p.name).into_owned(),
                format!("{:04x}:{:04x}", p.vid, p.pid),
                escape(serial).into_owned(),
                state,
            ]
        })
        .collect();
    if plain {
        for r in rows {
            println!("{} {} serial={} {}", r[0], r[1], r[2], r[3]);
        }
    } else {
        crate::cmd::hub::print_table(&["PROBE", "VID:PID", "SERIAL", "STATE"], rows);
    }
    Ok(())
}

/// One `ww list --plain` line: the device's fields, how it is reached and its state. Every device/hub-supplied
/// field is escaped (TOOL-19): `location` carries the raw USB serial too, `product` and `label` are free text.
fn plain_line(board: &ListedBoard) -> String {
    let d = &board.device;
    // DeviceInfo's own Display interleaves literal text (quotes, `serial=`, ..) with the device's own strings;
    // escaping the whole rendered line is safe because this line never carries colour codes
    let mut line = format!(
        "{} via={} state=\"{}\"",
        Untrusted(&d.info.to_string()),
        reach_text(d.reach),
        state_text(&d.state)
    );
    if !board.also.is_empty() {
        line.push_str(&format!(" also=\"{}\"", also_text(&board.also)));
    }
    line
}

/// The ALSO column: the other ways to the same board, `can:can0:3 open (hub)`, keys escaped.
fn also_text(also: &[ListedDevice]) -> String {
    let text = |d: &ListedDevice| format!("{} {}", escape(&d.key), state_text(&d.state));
    also.iter().map(text).collect::<Vec<_>>().join(", ")
}

fn reach_text(reach: Reach) -> &'static str {
    match reach {
        Reach::Hub => "hub",
        Reach::Direct => "direct",
        Reach::Both => "both",
    }
}

/// `lent by ww (pid 7): probe-rs reset`: who lent the device out of the hub (SRV-32) and what for.
pub(crate) fn lent_text(claim: &ww_hub_api::ClaimEntryOwned) -> String {
    let mut text = format!(
        "lent by {} (pid {})",
        escape(&claim.holder.program),
        claim.holder.pid
    );
    if !claim.purpose.is_empty() {
        text.push_str(&format!(": {}", escape(&claim.purpose)));
    }
    text
}

/// The STATE column: `free`, `open (hub)`, `held by g0b1re (pid 4242)`, ...; the holder's strings escaped.
fn state_text(state: &DeviceState) -> String {
    let by = |h: &Holder| format!("{} (pid {})", escape(&h.program), h.pid);
    match state {
        DeviceState::Absent => "absent".into(),
        DeviceState::Present => "free".into(),
        DeviceState::Open => "open (hub)".into(),
        DeviceState::Held(holder) => format!("held by {}", by(holder)),
        DeviceState::Faulted(why) => format!("faulted: {}", escape(why)),
        DeviceState::Lent { holder, purpose } if purpose.is_empty() => {
            format!("lent by {}", by(holder))
        }
        DeviceState::Lent { holder, purpose } => {
            format!("lent by {}: {}", by(holder), escape(purpose))
        }
        _ => "unknown".into(),
    }
}

/// The devices as a table.
fn print_table(devices: &[ListedBoard]) {
    let (header, rows) = table(devices);
    crate::cmd::hub::print_table(&header, rows);
}

/// The header and rows of the table: the BOARD column only when a device names its board (SRV-112), the STATE column only
/// when one isn't free, the ALSO column only when a board is reached in more than one way.
fn table(devices: &[ListedBoard]) -> (Vec<&'static str>, Vec<Vec<String>>) {
    let with_state = devices
        .iter()
        .any(|b| b.device.state != DeviceState::Present);
    let with_also = devices.iter().any(|b| !b.also.is_empty());
    let with_board = devices.iter().any(|b| api_board(&b.device.info).is_some());
    let mut header = vec!["LOCATION", "PRODUCT", "SERIAL", "API", "HASH", "LABEL"];
    if with_board {
        header.push("BOARD");
    }
    if with_state {
        header.push("STATE");
    }
    if with_also {
        header.push("ALSO");
    }
    let rows = devices
        .iter()
        .map(|b| {
            let mut row = device_row(&b.device.info).to_vec();
            if with_board {
                let board = api_board(&b.device.info).unwrap_or_default();
                row.push(escape(board).into_owned());
            }
            if with_state {
                row.push(state_text(&b.device.state));
            }
            if with_also {
                row.push(also_text(&b.also));
            }
            row
        })
        .collect();
    (header, rows)
}

/// Number and revision of the device's board as its API id names them, `b135b`.
pub(crate) fn api_board(d: &DeviceInfo) -> Option<&str> {
    d.api.as_ref()?.board.as_deref()
}

/// One table row of a device, `location`/`product`/`serials`/`label` escaped (TOOL-19).
fn device_row(d: &DeviceInfo) -> [String; 6] {
    let (api, hash) = match &d.api {
        Some(api) => (
            format!("{}@{}", escape(&api.gid), api.version),
            if api.signature.hash.is_empty() {
                String::new()
            } else {
                api.signature.to_string()
            },
        ),
        None => (String::new(), String::new()),
    };
    [
        escape(&d.location).into_owned(),
        escape(&d.product).into_owned(),
        escape(&d.serials.join(",")).into_owned(),
        api,
        hash,
        escape(&d.user_label).into_owned(),
    ]
}

#[cfg(test)]
mod tests {
    use shrink_wrap::UNib32;
    use wire_weaver_client::can::discovery::HostId;
    use wire_weaver_client::ww_si::origins::DeviceMicros;

    use super::*;

    #[test]
    fn uptime_shows_its_two_largest_parts() {
        let cases = [
            (12, "12s"),
            (312, "5m 12s"),
            (7500, "2h 5m"),
            (273_600, "3d 4h"),
        ];
        for (seconds, text) in cases {
            assert_eq!(uptime_text(seconds), text);
        }
    }

    #[test]
    fn hosts_that_get_in_each_other_s_way_are_told_in_plain_words() {
        let node = |id| NodeId(UNib32(id));
        let host = |id, number| OtherHost {
            host: HostId(number),
            node: node(id),
            allocator: false,
            time_leader: false,
            starting: false,
            heard_at: DeviceMicros::from_raw(0),
        };
        let alone = Heard {
            hosts: vec![OtherHost {
                allocator: true,
                time_leader: true,
                ..host(63, 1)
            }],
            moved: Some((node(63), node(62))),
            ..Heard::default()
        };
        let expected = [
            "note: another host is on this bus as node 63: it hands out the node ids and gives the time",
            "note: node id 63 is taken by another host or a board: this PC is node 62 now",
        ];
        assert_eq!(heard_lines(&alone), expected);

        let hosts = [host(63, 1), host(63, 2)];
        let both = Heard {
            hosts: hosts
                .map(|host| OtherHost {
                    allocator: true,
                    ..host
                })
                .to_vec(),
            ..Heard::default()
        };
        let lines = heard_lines(&both);
        let warnings: Vec<_> = lines
            .iter()
            .filter(|line| line.starts_with("warning"))
            .collect();
        let expected = [
            "warning: two hosts have the node id 63",
            "warning: 2 hosts hand out node ids, one should: nodes 63, 63",
        ];
        assert_eq!(warnings, expected);
        assert!(heard_lines(&Heard::default()).is_empty());
    }

    fn buses() -> AdapterList {
        let opens = |text: &str| AdapterState::Opens(text.into());
        let rates = wire_weaver_client::can::BusBitRates {
            nominal: wire_weaver_client::can::BitRate::new(500_000),
            data: None,
        };
        AdapterList::from_iter([
            CanAdapter::new("ww_can:0B135A01", AdapterRate::InName, opens("free"))
                .short(Some("ww_can".into()))
                .product("Bridge\x1b[2J")
                .label("left")
                .with_more_channels(),
            CanAdapter::new("can0", AdapterRate::OfInterface(Some(rates)), opens("up")),
        ])
    }

    #[test]
    fn a_can_bus_row_has_the_name_to_type() {
        let rows = bus_rows(&buses());
        let expected = [
            "ww_can:0B135A01@RATE",
            "ww_can@RATE",
            "free",
            "in the name",
            "Bridge\\u{1b}[2J",
            "left",
        ];
        assert_eq!(rows[0], expected);
        assert_eq!(rows[1][..4], ["can0", "-", "up", "500k"]);
    }

    #[test]
    fn the_notes_end_in_a_command_that_works() {
        let notes = bus_notes(&buses());
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert_eq!(
            notes.last().map(String::as_str),
            Some("The nodes of a bus: ww list --can ww_can@1M")
        );
        assert_eq!(shell_word("ww_can:it's@1M"), r"'ww_can:it'\''s@1M'");
        assert_eq!(bus_notes(&AdapterList::default()), Vec::<String>::new());
    }

    /// A device whose product string carries a terminal title-change escape (TOOL-19): the table row comes out
    /// with the ESC and BEL bytes escaped, keeping the rest of the text readable.
    #[test]
    fn device_row_escapes_a_hostile_product_string() {
        let d = DeviceInfo {
            location: "usb 3-1.2 c0de:cafe".into(),
            manufacturer: "Acme".into(),
            product: "\x1b]0;evil\x07Widget".into(),
            serials: vec!["0B135A01".into()],
            user_label: String::new(),
            api: None,
            usb: None,
        };
        let row = device_row(&d);
        assert_eq!(row[1], "\\u{1b}]0;evil\\u{7}Widget");
        assert!(!row[1].contains('\x1b'));
    }

    fn holder(program: &str) -> Holder {
        Holder {
            pid: 42,
            program: program.into(),
            exe: String::new(),
            mode: wire_weaver_client::holders::Mode::Direct,
            since: std::time::UNIX_EPOCH,
            ww_version: String::new(),
            kind: String::new(),
            user: String::new(),
            host: String::new(),
            label: String::new(),
            purpose: String::new(),
            instance_id: 0,
            handover: String::new(),
        }
    }

    fn device(product: &str, label: &str, state: DeviceState) -> ListedDevice {
        ListedDevice {
            key: "usb:c0de:cafe:0B135A01".into(),
            transport: wire_weaver_client::device_list::Transport::Usb,
            reach: Reach::Direct,
            state,
            tunnels: 0,
            info: DeviceInfo {
                location: "usb 3-1.2 c0de:cafe".into(),
                manufacturer: "Acme".into(),
                product: product.into(),
                serials: vec!["0B135A01".into()],
                user_label: label.into(),
                api: None,
                usb: None,
            },
            urls: Vec::new(),
        }
    }

    fn board(device: ListedDevice) -> ListedBoard {
        ListedBoard {
            device,
            also: Vec::new(),
        }
    }

    /// A board on USB and on a CAN bus is one row, with its node on the bus and who has it.
    #[test]
    fn a_board_on_two_transports_shows_both() {
        let usb = device("Widget", "", DeviceState::Present);
        let mut can = device("Widget", "", DeviceState::Open);
        can.key = "can:can0\x1b:3".into();
        can.transport = wire_weaver_client::device_list::Transport::Can;
        let devices = boards(vec![can, usb]);
        let also = "can:can0\\u{1b}:3 open (hub)";
        let (header, rows) = table(&devices);
        assert_eq!(header.last(), Some(&"ALSO"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].last().map(String::as_str), Some(also));
        let line = plain_line(&devices[0]);
        assert!(
            line.ends_with(&format!("state=\"free\" also=\"{also}\"")),
            "{line}"
        );
    }

    /// The plain line escapes the same way, product and label both, and the holder's program in the state
    /// (TOOL-19).
    #[test]
    fn plain_line_escapes_product_label_and_holder() {
        let d = device(
            "\x1b]0;evil\x07Widget",
            "left\u{202e}bench",
            DeviceState::Held(Box::new(holder("\x1b[2Jprog"))),
        );
        let line = plain_line(&board(d));
        assert!(line.contains("\\u{1b}]0;evil\\u{7}Widget"), "{line}");
        assert!(line.contains("left\\u{202e}bench"), "{line}");
        assert!(line.contains("held by \\u{1b}[2Jprog (pid 42)"), "{line}");
        assert!(line.contains(" via=direct "), "{line}");
        assert!(!line.contains('\x1b'));
        assert!(!line.contains('\u{202e}'));
    }

    /// A device whose API id names its board (SRV-112) adds the BOARD column, empty for the others, and `board=` to its
    /// plain line.
    #[test]
    fn table_shows_the_board_a_device_names() {
        let mut named = device("Portwright", "left", DeviceState::Present);
        let id = wire_weaver::api_id::parse("ww:portwright_api@0.2.0 n=pw b=b135b").unwrap();
        named.info.api = Some((&id).into());
        let (named, other) = (
            board(named),
            board(device("Widget", "", DeviceState::Present)),
        );
        let line = plain_line(&named);
        assert!(line.contains(" short=pw board=b135b label="), "{line}");
        let (header, rows) = table(&[named, other]);
        assert_eq!(header.last(), Some(&"BOARD"));
        assert_eq!(rows[0].last().map(String::as_str), Some("b135b"));
        assert_eq!(rows[1].last().map(String::as_str), Some(""));
    }

    /// Free devices alone: no STATE column; one held device adds it, with who holds it.
    #[test]
    fn table_shows_state_when_a_device_is_not_free() {
        let free = board(device("Widget", "", DeviceState::Present));
        let (header, rows) = table(std::slice::from_ref(&free));
        assert_eq!(header.last(), Some(&"LABEL"));
        assert_eq!(rows[0].len(), 6);

        let held = DeviceState::Held(Box::new(holder("scope")));
        let held = board(device("Widget", "", held));
        let (header, rows) = table(&[free, held]);
        assert_eq!(header.last(), Some(&"STATE"));
        assert_eq!(rows[0][6], "free");
        assert_eq!(rows[1][6], "held by scope (pid 42)");
    }
}

/// `ww list`.
fn command() -> clap::Command {
    ListArgs::augment_args(clap::Command::new("list"))
        .about("List connected devices implementing a WireWeaver API, without opening them")
        .long_about(
            "List connected devices implementing a WireWeaver API, without opening them\n\nOnly devices matching the \
             device selection (flags, env variables and ww.toml) are shown.\n\nWith --can alone, the CAN buses this PC can \
             open (USB adapters, boards serving ww_can_bus, SocketCAN interfaces), each with the name to type; none is \
             opened.\n\nWith --can BUS, the nodes of a CAN bus: \
             ww opens the bus and only listens to the heartbeat each node sends once a second (node id, state, \
             uptime, a hash of its API and of its unique id), sending no frame (its controller acknowledges frames, as \
             every controller on the bus does). --roll-call then sends one node info \
             read to every node, which each answers with its API hash, unique id and firmware version: product and \
             serial come from those. Examples:\n\n  ww list\n  ww list --can\n  ww list --can ww_can@1M\n  ww list --can can0 \
             --roll-call\n  ww list --probes",
        )
}

fn run(run: Run<'_>) -> BoxFuture<'_, Result<Ran>> {
    Box::pin(async move {
        let args = ListArgs::from_arg_matches(&run.matches)?;
        list(args, run.selection()).await?;
        Ok(Ran::DONE)
    })
}

inventory::submit! {
    CommandDef::new("list", 10, command, run)
        .globals(&[("", GlobalFlags::Device)])
        .connection(|_| Ok(Connection::SELECTION))
        .log_level(|_| LevelFilter::WARN)
}
