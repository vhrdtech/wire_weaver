//! `ww bus budget`: the load of a CAN bus, computed from its bus API (CBUS-9).

use std::path::PathBuf;

use anyhow::Result;
use clap::{Args, ValueHint};
use clap_complete::ArgValueCandidates;
use console::style;
use wire_weaver_client::can::budget::{
    Budget, COMMON_BIT_RATES, ItemLoad, Missing, NodeCount, Rate, Share, Traffic, compute,
};
use wire_weaver_client::can::{AdapterRate, BusBitRates, parse_bit_rates};
use wire_weaver_client::ww_self::bus_schedule::BusPlan;
use wire_weaver_client::ww_self::{ApiBundleOwned, generics};
use ww_si::Bytes;

use crate::cmd::hub::print_table;
use crate::complete;
use crate::registry::Ran;

/// The load of a CAN bus at each bit rate, from its bus API and how often its messages are sent
///
/// Counts heartbeats, time syncs, syncs, writes without replies and published properties, each with the longest value
/// its type can take. The publications of the bus API's `schedule!` are counted by themselves, once a period from each
/// node, and --publish adds nothing for a node that has a slot for the property. For the rest the bus API doesn't say
/// how often it is sent, so give the rates: a sync or a staged property without one is listed as not counted. Give a
/// request that is sent twice, with `repeat(2)`, twice its rate. Not counted, nor listed: other published properties
/// without a rate, requests with replies, link sessions and repeated frames. An item is named by a role or a group and
/// its path in the role's trait. Exits with 1 when no bit rate fits.
///
/// Examples:
///
///   ww bus budget tests/chorus_bus_api
///   ww bus budget tests/chorus_bus_api --sync step=500 --write joint.torque=500
///   ww bus budget tests/chorus_bus_api --publish imu.tilt=100 --nodes imu=2 --bit-rate 500k,1M/5M --limit 50
#[derive(Args)]
#[command(verbatim_doc_comment)]
pub(super) struct BudgetArgs {
    /// Folder of the crate that defines the bus API
    #[arg(value_hint = ValueHint::DirPath)]
    path: PathBuf,

    /// Trait name, when the crate has more than one
    #[arg(long, value_name = "TRAIT")]
    name: Option<String>,

    /// Syncs of a sync point a second: step=500
    #[arg(long = "sync", value_name = "POINT=HZ", value_parser = named_rate)]
    syncs: Vec<(String, Rate)>,

    /// Writes of a property a second: to one group (leg.torque=500) or to all groups of a role (joint.torque=500)
    #[arg(long = "write", value_name = "ITEM=HZ", value_parser = named_rate)]
    writes: Vec<(String, Rate)>,

    /// A sync or a write, by its name in --sync or --write, that runs at a shared time: step. Its messages are longer
    #[arg(long = "timed", value_name = "NAME")]
    timed: Vec<String>,

    /// Times a second each node publishes a property: joint.angle=50
    #[arg(long = "publish", value_name = "ITEM=HZ", value_parser = named_rate)]
    publishes: Vec<(String, Rate)>,

    /// Nodes that serve a role: imu=2. By default the members of the role's groups
    #[arg(long, value_name = "ROLE=COUNT", value_parser = named_count)]
    nodes: Vec<(String, NodeCount)>,

    /// Nodes on the bus, when some serve several roles. By default the nodes of all roles added up
    #[arg(long, value_name = "COUNT", value_parser = count)]
    nodes_total: Option<NodeCount>,

    /// The most bytes a value takes, for a type whose values differ in size: imu.log=32
    #[arg(long = "size", value_name = "ITEM=BYTES", value_parser = named_size)]
    sizes: Vec<(String, Bytes<u32>)>,

    /// Heartbeats of each node a second
    #[arg(long, value_name = "HZ", value_parser = rate, default_value = "1")]
    heartbeat: Rate,

    /// Time syncs a second, 0 for a bus without a time leader
    #[arg(long, value_name = "HZ", value_parser = rate, default_value = "4")]
    time_sync: Rate,

    /// Bit rates to compare, a data bit rate after a slash for CAN FD: 500k,1M/5M. By default the common ones
    #[arg(
        long = "bit-rate",
        value_name = "RATE[/DATA_RATE]",
        value_delimiter = ',',
        value_parser = bit_rates,
        add = ArgValueCandidates::new(complete::can_bit_rates)
    )]
    bit_rates: Vec<BusBitRates>,

    /// The worst-case load that still fits, in percent: the rest is for requests, replies and repeated frames
    #[arg(long, value_name = "PERCENT", default_value_t = 70, value_parser = clap::value_parser!(u8).range(1..=100))]
    limit: u8,
}

/// `ww bus budget`.
pub(super) fn budget(args: BudgetArgs) -> Result<Ran> {
    let mut bundle = wire_weaver_core::load(&args.path, args.name, false)?;
    generics::prepare(&mut bundle)?;
    let traffic = Traffic {
        syncs: args.syncs,
        writes: args.writes,
        timed: args.timed,
        publishes: args.publishes,
        nodes: args.nodes,
        nodes_total: args.nodes_total,
        sizes: args.sizes,
        heartbeat: args.heartbeat,
        time_sync: args.time_sync,
    };
    let rates = if args.bit_rates.is_empty() {
        COMMON_BIT_RATES.to_vec()
    } else {
        args.bit_rates
    };
    let limit = Share::new(u64::from(args.limit) * 10_000);
    let budget = compute(&bundle, &traffic, &rates, limit)?;
    print(&budget, args.limit);
    for name in in_schedule(&bundle, &traffic.publishes)? {
        eprintln!(
            "`{name}` is in the schedule: its nodes with a slot are counted at the schedule's rate"
        );
    }
    Ok(Ran {
        passed: budget.totals.iter().any(|total| total.fits),
        ..Ran::DONE
    })
}

/// The names of `publishes` that the bus's schedule publishes too, by a group (`leg.angle`) or by a role
/// (`joint.angle`).
fn in_schedule<'a>(
    bundle: &ApiBundleOwned,
    publishes: &'a [(String, Rate)],
) -> Result<Vec<&'a str>> {
    let Some(bus) = &bundle.bus else {
        return Ok(Vec::new());
    };
    let Some(plan) = BusPlan::new(bundle, &bundle.root.items, bus)? else {
        return Ok(Vec::new());
    };
    let role_of = |group: &str| {
        let role = bus.groups.iter().find(|entry| entry.ident == group)?.role;
        let item = bundle.root.items.iter().find(|item| item.id == role)?;
        Some(item.ident.as_str())
    };
    let is_scheduled = |name: &str| {
        let Some((first, path)) = name.split_once('.') else {
            return false;
        };
        plan.items.iter().any(|item| {
            let Some((group, item_path)) = item.name.split_once('.') else {
                return false;
            };
            item_path == path && (first == group || role_of(group) == Some(first))
        })
    };
    let names = publishes.iter().map(|(name, _)| name.as_str());
    Ok(names.filter(|name| is_scheduled(name)).collect())
}

fn print(budget: &Budget, limit: u8) {
    let rates: Vec<String> = budget
        .totals
        .iter()
        .map(|total| bit_rates_text(total.rates))
        .collect();
    println!("Load in percent, worst case / typical");
    let mut header = vec!["ITEM", "MESSAGE", "PER SECOND", "BYTES"];
    header.extend(rates.iter().map(String::as_str));
    let mut rows: Vec<Vec<String>> = budget.items.iter().map(item_row).collect();
    let mut total = vec![
        "total".to_owned(),
        String::new(),
        String::new(),
        String::new(),
    ];
    total.extend(budget.totals.iter().map(|total| {
        let text = loads(total.worst, total.typical);
        let text = style(text).bold();
        let text = match (total.fits, budget.uncounted.is_empty()) {
            (true, true) => text.green(),
            (true, false) => text.yellow(),
            (false, _) => text.red(),
        };
        text.to_string()
    }));
    rows.push(total);
    print_table(&header, rows);

    println!();
    let fits: Vec<&str> = budget
        .totals
        .iter()
        .zip(&rates)
        .filter(|(total, _)| total.fits)
        .map(|(_, rate)| rate.as_str())
        .collect();
    let text = style(verdict(&fits, limit, budget.uncounted.len()));
    let text = match (fits.is_empty(), budget.uncounted.is_empty()) {
        (true, _) => text.red(),
        (false, true) => text.green(),
        (false, false) => text.yellow(),
    };
    println!("{text}");
    for entry in &budget.uncounted {
        let name = &entry.name;
        let text = match entry.missing {
            Missing::SyncRate => format!("syncs of {name}, add --sync {name}=HZ"),
            Missing::WriteRate => format!("writes of {name}, add --write {name}=HZ"),
            Missing::Nodes => format!("heartbeats of {name}, add --nodes {name}=COUNT"),
            other => format!("{name}: {other:?}"),
        };
        println!("{} {text}", style("Not counted:").yellow());
    }
}

/// Which bit rates `fits` are enough: for everything only when nothing is `uncounted`.
fn verdict(fits: &[&str], limit: u8, uncounted: usize) -> String {
    let rates = fits.join(", ");
    let missing = match uncounted {
        _ if fits.is_empty() => {
            return format!("No bit rate fits under {limit} % in the worst case");
        }
        0 => return format!("Fits under {limit} % in the worst case: {rates}"),
        1 => "1 more is not counted".to_owned(),
        more => format!("{more} more are not counted"),
    };
    format!("The counted messages alone are under {limit} % in the worst case: {rates}. {missing}:")
}

fn item_row(item: &ItemLoad) -> Vec<String> {
    let name = match item.name.as_str() {
        "" => "-",
        name => name,
    };
    let mut row = vec![
        name.to_owned(),
        item.message.to_string(),
        rate_text(item.rate.get()),
        item.size.get().to_string(),
    ];
    let loads = item
        .loads
        .iter()
        .map(|load| loads(load.worst, load.typical));
    row.extend(loads);
    row
}

/// `12.34 / 11.02`, in percent.
fn loads(worst: Share, typical: Share) -> String {
    // the worst case is never shown lower than it is
    let hundredths = |share: u64| {
        let share = share.div_ceil(100);
        format!("{}.{:02}", share / 100, share % 100)
    };
    format!(
        "{} / {}",
        hundredths(worst.get()),
        hundredths(typical.get())
    )
}

/// `rate` mHz in hertz, `0.5`.
fn rate_text(rate: u64) -> String {
    match rate % 1000 {
        0 => (rate / 1000).to_string(),
        rest => {
            let digits = format!("{rest:03}");
            format!("{}.{}", rate / 1000, digits.trim_end_matches('0'))
        }
    }
}

/// `500k` or `1M/5M`, as [parse_bit_rates] reads it.
pub(crate) fn bit_rates_text(rates: BusBitRates) -> String {
    AdapterRate::OfInterface(Some(rates))
        .text()
        .unwrap_or_default()
}

fn bit_rates(text: &str) -> Result<BusBitRates, String> {
    parse_bit_rates(text).map_err(|e| e.to_string())
}

/// A rate in hertz, down to a thousandth: `500`, `0.5`.
fn rate(text: &str) -> Result<Rate, String> {
    let error = || format!("{text:?} is no rate in hertz, such as 500 or 0.5 (up to 4 million)");
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let (whole, part) = text.split_once('.').unwrap_or((text, "0"));
    if !digits(whole) || !digits(part) || part.len() > 3 {
        return Err(error());
    }
    // three digits after the point are the thousandths
    let thousandths: Result<u32, _> = format!("{whole}{part:0<3}").parse();
    thousandths.map(Rate::new).map_err(|_too_big| error())
}

fn count(text: &str) -> Result<NodeCount, String> {
    let count: Result<u32, _> = text.parse();
    count.map(NodeCount::new).map_err(|e| e.to_string())
}

/// The name and the value of `NAME=VALUE`.
fn named<T>(
    text: &str,
    value: impl FnOnce(&str) -> Result<T, String>,
) -> Result<(String, T), String> {
    match text.split_once('=') {
        Some((name, text)) if !name.is_empty() => Ok((name.to_owned(), value(text)?)),
        _ => Err("a name, `=` and a number are expected".to_owned()),
    }
}

fn named_rate(text: &str) -> Result<(String, Rate), String> {
    named(text, rate)
}

fn named_count(text: &str) -> Result<(String, NodeCount), String> {
    named(text, count)
}

fn named_size(text: &str) -> Result<(String, Bytes<u32>), String> {
    named(text, |size| {
        let size: Result<u32, _> = size.parse();
        size.map(Bytes::new).map_err(|e| e.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rate_is_read_in_thousandths_of_a_hertz() {
        for (text, thousandths) in [("500", 500_000), ("0.5", 500), ("0", 0), ("1.025", 1025)] {
            assert_eq!(rate(text), Ok(Rate::new(thousandths)), "{text}");
            assert_eq!(rate_text(u64::from(thousandths)), text);
        }
        for text in ["", "-1", "+1", "1.", ".5", "0.0001", "1k", "4294968", "1e3"] {
            assert!(rate(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_value_has_a_name() {
        assert_eq!(
            named_rate("leg.torque=2"),
            Ok(("leg.torque".to_owned(), Rate::new(2000)))
        );
        for text in ["leg.torque", "=2", "leg.torque=", "leg.torque=fast"] {
            assert!(named_rate(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_slower_data_phase_is_refused() {
        assert!(bit_rates("1M/5M").is_ok());
        let error = bit_rates("1M/500k").unwrap_err();
        assert!(error.contains("below the nominal"), "{error}");
    }

    #[test]
    fn the_verdict_is_for_the_counted_messages() {
        assert_eq!(
            verdict(&["500k", "1M"], 70, 0),
            "Fits under 70 % in the worst case: 500k, 1M"
        );
        assert_eq!(
            verdict(&["1M"], 70, 1),
            "The counted messages alone are under 70 % in the worst case: 1M. 1 more is not counted:"
        );
        assert!(verdict(&["1M"], 70, 3).ends_with("3 more are not counted:"));
        assert!(verdict(&[], 70, 3).starts_with("No bit rate fits"));
    }

    #[test]
    fn a_load_is_rounded_up() {
        assert_eq!(loads(Share::new(123_401), Share::new(700)), "12.35 / 0.07");
    }

    #[test]
    fn the_defaults_are_those_of_the_library() {
        let traffic = Traffic::default();
        assert_eq!(rate("1"), Ok(traffic.heartbeat));
        assert_eq!(rate("4"), Ok(traffic.time_sync));
    }

    #[test]
    fn a_rate_for_a_scheduled_property_is_told_apart() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/chorus_bus_api");
        let mut bundle = wire_weaver_core::load(&path, None, false).unwrap();
        generics::prepare(&mut bundle).unwrap();
        let names = ["joint.angle", "leg.angle", "imu.tilt", "leg.torque"];
        let publishes: Vec<_> = names.map(|name| (name.to_owned(), Rate::new(1))).into();
        let scheduled = in_schedule(&bundle, &publishes).unwrap();
        assert_eq!(scheduled, ["joint.angle", "leg.angle"]);
    }

    #[test]
    fn a_bus_api_has_a_budget() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/chorus_bus_api");
        let args = |rate: &str, limit| BudgetArgs {
            path: path.clone(),
            name: None,
            syncs: vec![("step".to_owned(), Rate::new(400_000))],
            writes: vec![("joint.torque".to_owned(), Rate::new(400_000))],
            timed: vec!["step".to_owned()],
            publishes: Vec::new(),
            nodes: Vec::new(),
            nodes_total: None,
            sizes: Vec::new(),
            heartbeat: Rate::new(1000),
            time_sync: Rate::new(4000),
            bit_rates: vec![bit_rates(rate).unwrap()],
            limit,
        };
        // also with the limits and the sensors not counted
        assert!(budget(args("1M", 70)).unwrap().passed);
        // 2000 writes, 400 syncs and the schedule's 1400 publications are more than a bus at 125 kbit/s carries
        assert!(!budget(args("125k", 100)).unwrap().passed);
    }
}
