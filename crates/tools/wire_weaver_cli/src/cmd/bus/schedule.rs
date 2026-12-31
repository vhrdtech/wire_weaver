//! `ww bus schedule`: the cycle of a bus's `schedule!` drawn from its bus API, and on a live bus which nodes send by the
//! same table and what became of their slots (CBUS-23).
//!
//! [Timeline] is what the bus API alone says, [live] what each node says in its `ww_chorus_api::SlotSchedule`.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, ValueHint};
use console::style;
use serde::{Serialize, Serializer};
use shrink_wrap::DeserializeShrinkWrap;
use wire_weaver_client::can::bus_client::GroupId;
use wire_weaver_client::can::discovery::{self, HeardNode};
use wire_weaver_client::can::{CanBus, CanNodeId};
use wire_weaver_client::ww_self::{ApiItemKindOwned, ValueOwned};
use wire_weaver_client::{ClientConfig, Commander, DynClient, DynResource, DynResourceKind};
use ww_can_schedule::frame_time::worst_case;
use ww_can_schedule::{BitRates, CLOCK_LIMIT, LATE_START, ScheduleTable};
use ww_chorus_api::{Cause, ScheduleHash, Sending, SlotReport};
use ww_si::Micros;

use super::api::BusApi;
use super::{API_ID, listen_time, open_selected};
use crate::cmd::hub::print_table;
use crate::cmd::list::{LISTEN_MS_MAX, LISTEN_MS_MIN, heard_to_the_end, warn_heard};
use crate::device::Selection;
use crate::registry::Ran;

/// The width of the drawing of a cycle, in characters.
const BAR_WIDTH: u64 = 72;

/// The crate and the trait that a node mounts to tell of its schedule.
const TRAIT_CRATE: &str = "ww_chorus_api";
const TRAIT_NAME: &str = "SlotSchedule";

/// The most levels of a node's API that are looked through for the trait.
const DEPTH_MAX: usize = 8;

/// The cycle of a bus's schedule, with each slot, and compared with the nodes on a live bus
///
/// Draws one cycle: the hold, each slot, the reserve and the free time, and the two jitter bounds of a slot, from the
/// bus API alone. With --can, each node on the bus is asked over a session for its `ww_chorus_api::SlotSchedule`: the
/// hash of its table is compared with the one of --api, a node that differs or lacks the trait is named, and the counts
/// of its slots are shown. The counts wrap; run it twice to see what changes. Exits with 1 when a node differs, lacks the
/// trait or can't be read.
///
/// Examples:
///
///   ww bus schedule --api tests/chorus_bus_api
///   ww bus schedule --api api_snapshots/robot_api_0_1_0.ron --json
///   ww bus schedule --can can0 --api tests/chorus_bus_api
#[derive(Args)]
#[command(verbatim_doc_comment)]
pub(super) struct ScheduleArgs {
    /// Folder of the crate that defines the bus API, or a snapshot file of it (.ron)
    #[arg(id = API_ID, long = "api", value_name = "PATH", default_value = ".", value_hint = ValueHint::AnyPath)]
    api: PathBuf,

    /// Trait name, when the crate has more than one
    #[arg(long, value_name = "TRAIT")]
    name: Option<String>,

    /// How long to listen for the nodes first: each one sends a heartbeat a second
    #[arg(long, value_name = "MS", default_value_t = 1500, value_parser = clap::value_parser!(u64).range(LISTEN_MS_MIN..=LISTEN_MS_MAX))]
    listen_ms: u64,

    /// Print the cycle, and what each node answered, as one JSON value
    #[arg(long)]
    json: bool,
}

/// `ww bus schedule`.
pub(super) async fn schedule(args: ScheduleArgs, selection: &Selection) -> Result<Ran> {
    let timeline = Timeline::load(&args.api, args.name)?;
    let nodes = if selection.can_bus().is_some() {
        let bus = open_selected(selection, "schedule").await?;
        let config = ClientConfig::default();
        Some(live(&bus, &timeline, listen_time(args.listen_ms), &config).await?)
    } else {
        None
    };
    let passed = nodes.iter().flatten().all(|node| node.verdict.is_same());
    if args.json {
        let out = Output {
            v: 1,
            cycle: &timeline,
            nodes: nodes.as_deref(),
        };
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        print!("{}", timeline.text());
        if let Some(nodes) = &nodes {
            println!();
            print_nodes(&timeline, nodes);
        }
    }
    Ok(Ran {
        passed,
        ..Ran::DONE
    })
}

#[derive(Serialize)]
struct Output<'a> {
    /// The version of this JSON form.
    v: u32,
    cycle: &'a Timeline,
    #[serde(skip_serializing_if = "Option::is_none")]
    nodes: Option<&'a [NodeSchedule]>,
}

fn micros<S: Serializer>(value: &Micros<u32>, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_u32(value.get())
}

/// A slot in a [Timeline].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TimelineSlot {
    /// Its place in the table.
    pub slot: u16,
    /// When it starts, from the start of the cycle.
    #[serde(rename = "start_us", serialize_with = "micros")]
    pub start: Micros<u32>,
    /// How long it lasts.
    #[serde(rename = "length_us", serialize_with = "micros")]
    pub length: Micros<u32>,
    /// The property, `leg.angle`.
    pub item: String,
    /// The group of the node that sends, `leg[1]`.
    pub group: String,
    /// Its rank in the group (a raw protocol field).
    pub rank: u8,
}

/// The cycle of a schedule, from the bus API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Timeline {
    /// The length of a cycle.
    #[serde(rename = "every_us", serialize_with = "micros")]
    pub every: Micros<u32>,
    /// The slowest arbitration bit rate the table fits, in bits per second.
    pub nominal_bit_rate: u32,
    /// The slowest data bit rate, `None` on classic CAN.
    pub data_bit_rate: Option<u32>,
    /// The hash of the table, as nodes serve it.
    pub hash: u64,
    /// The end of the hold and the start of the first slot.
    #[serde(rename = "block_start_us", serialize_with = "micros")]
    pub block_start: Micros<u32>,
    /// The end of the last slot and the start of the reserve.
    #[serde(rename = "slots_end_us", serialize_with = "micros")]
    pub slots_end: Micros<u32>,
    /// The end of the reserve, where the free time starts.
    #[serde(rename = "close_us", serialize_with = "micros")]
    pub close: Micros<u32>,
    /// The jitter of a slot's start while every node on the bus knows the schedule.
    #[serde(rename = "jitter_us", serialize_with = "micros")]
    pub jitter: Micros<u32>,
    /// The jitter when a node without the schedule sends one long frame during the block.
    #[serde(rename = "jitter_foreign_us", serialize_with = "micros")]
    pub jitter_foreign: Micros<u32>,
    /// By their start.
    pub slots: Vec<TimelineSlot>,
}

impl Timeline {
    /// The cycle of the schedule of the bus API at `path`: a crate folder, or a snapshot file.
    ///
    /// # Errors
    ///
    /// The bus API can't be read, has no schedule, or its schedule has no table.
    pub fn load(path: &Path, name: Option<String>) -> Result<Self> {
        let api = BusApi::load(path, name)?;
        let Some(plan) = api.plan()? else {
            bail!(
                "the bus API in {} has no schedule!: nothing is sent in slots",
                path.display()
            );
        };
        let names: Vec<String> = plan.items.iter().map(|item| item.name.clone()).collect();
        plan.with_table(|table| Timeline::of(&api, &names, table))
    }

    fn of(api: &BusApi, names: &[String], table: &ScheduleTable<'_>) -> Self {
        let ends = table.slots.iter().skip(1).map(|slot| slot.start);
        let ends = ends.chain([table.slots_end]);
        let slots = table.slots.iter().zip(ends).enumerate();
        let slots = slots.map(|(n, (slot, end))| {
            let item = names.get(usize::from(slot.item.get()));
            TimelineSlot {
                slot: u16::try_from(n).unwrap_or(u16::MAX),
                start: slot.start,
                length: Micros::new(end.get().saturating_sub(slot.start.get())),
                item: item.cloned().unwrap_or_default(),
                group: api.group_name(GroupId(slot.group.get())),
                rank: slot.rank.get(),
            }
        });
        let jitter = LATE_START.get() + 2 * CLOCK_LIMIT.get();
        let longest = longest_frame(table.at_least);
        Timeline {
            every: table.every,
            nominal_bit_rate: table.at_least.nominal.get(),
            data_bit_rate: table.at_least.data.map(|rate| rate.get()),
            hash: table.hash().0,
            block_start: table.block_start,
            slots_end: table.slots_end,
            close: table.close,
            jitter: Micros::new(jitter),
            jitter_foreign: Micros::new(jitter.saturating_add(longest)),
            slots: slots.collect(),
        }
    }

    /// The hold, the reserve and the free time.
    fn parts(&self) -> [(&'static str, u32, u32); 3] {
        [
            ("hold", 0, self.block_start.get()),
            (
                "reserve",
                self.slots_end.get(),
                self.close.get() - self.slots_end.get(),
            ),
            (
                "free",
                self.close.get(),
                self.every.get() - self.close.get(),
            ),
        ]
    }

    /// The cycle as a line of [BAR_WIDTH] characters: `h` for the hold, `#` and `=` for the slots in turn, `r` for the
    /// reserve and `.` for the free time.
    fn bar(&self) -> String {
        let every = u64::from(self.every.get().max(1));
        (0..BAR_WIDTH)
            .map(|column| {
                // the middle of the column
                let at = (column * 2 + 1) * every / (BAR_WIDTH * 2);
                let at = u32::try_from(at).unwrap_or(u32::MAX);
                if at < self.block_start.get() {
                    'h'
                } else if at < self.slots_end.get() {
                    let n = self
                        .slots
                        .iter()
                        .take_while(|s| s.start.get() <= at)
                        .count();
                    if n % 2 == 1 { '#' } else { '=' }
                } else if at < self.close.get() {
                    'r'
                } else {
                    '.'
                }
            })
            .collect()
    }

    /// The drawing and the table of the cycle, as the command prints them.
    pub fn text(&self) -> String {
        let data = self.data_bit_rate.map(|data| format!(" / {data}"));
        let mut out = format!(
            "Cycle of {} µs, at least {}{} bit/s, table hash {:016x}\n\n",
            self.every.get(),
            self.nominal_bit_rate,
            data.unwrap_or_default(),
            self.hash,
        );
        let _ = writeln!(out, "|{}|", self.bar());
        let _ = writeln!(out, "h hold, # and = slots, r reserve, . free\n");
        let [hold, reserve, free] = self.parts();
        let mut row = |start: u32, length: u32, what: &str| {
            let _ = writeln!(out, "{start:>9} µs  {length:>9} µs  {what}");
        };
        row(hold.1, hold.2, hold.0);
        for slot in &self.slots {
            let what = format!(
                "slot {}: {} #{} sends {}",
                slot.slot, slot.group, slot.rank, slot.item
            );
            row(slot.start.get(), slot.length.get(), &what);
        }
        row(reserve.1, reserve.2, reserve.0);
        row(free.1, free.2, free.0);
        let _ = writeln!(
            out,
            "\nJitter of a slot's start: {} µs when every node knows the schedule, {} µs when a node without it sends one \
             long frame in the block",
            self.jitter.get(),
            self.jitter_foreign.get()
        );
        out
    }
}

/// The time of the longest frame at `rates`, rounded up to µs.
fn longest_frame(rates: BitRates) -> u32 {
    let nanos = worst_case(true, rates.frame_len_max(), rates).get();
    u32::try_from(nanos.div_ceil(1_000)).unwrap_or(u32::MAX)
}

/// Whether a node sends by the table of the bus API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// It does.
    Same,
    /// It has another table: its hash.
    Differs(u64),
    /// It does not mount `SlotSchedule`.
    NoTrait,
    /// It could not be asked.
    Unreadable(String),
}

impl Verdict {
    /// Whether the node sends by the table.
    pub fn is_same(&self) -> bool {
        matches!(self, Verdict::Same)
    }
}

/// The counts of one of a node's slots, as the node serves them. They wrap.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SlotRow {
    /// The slot's place in the node's table.
    pub slot: u16,
    /// When it starts.
    #[serde(rename = "start_us", serialize_with = "micros")]
    pub start: Micros<u32>,
    /// Given to the controller.
    pub sent: u32,
    /// Those that came late in their slot.
    pub late: u32,
    /// Slots left empty.
    pub empty: u32,
    /// Slots skipped.
    pub skipped: u32,
    /// Frames that the controller did not send.
    pub not_sent: u32,
    /// Frames that a stop of this node may have delayed.
    pub delayed: u32,
}

impl From<SlotReport> for SlotRow {
    fn from(report: SlotReport) -> Self {
        SlotRow {
            slot: report.slot.get(),
            start: Micros::new(report.start.get().0),
            sent: report.sent.get().0,
            late: report.late.get().0,
            empty: report.empty.get().0,
            skipped: report.skipped.get().0,
            not_sent: report.not_sent.get().0,
            delayed: report.delayed.get().0,
        }
    }
}

/// What one node on the bus said about its schedule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NodeSchedule {
    /// Its node id (a raw protocol field).
    pub node: u8,
    /// How its table compares.
    pub verdict: Verdict,
    /// `slots`, or why it sends ordinary frames.
    pub sending: Option<String>,
    /// The counts of its slots, empty when it did not tell.
    pub slots: Vec<SlotRow>,
}

/// Asks every node heard on `bus` within `listen` for its schedule, over a session of its own made from `config`.
///
/// # Errors
///
/// The bus closed while it was listened to. A node that can't be asked has its own [Verdict].
pub async fn live(
    bus: &CanBus,
    timeline: &Timeline,
    listen: Duration,
    config: &ClientConfig,
) -> Result<Vec<NodeSchedule>> {
    let heard = discovery::listen(bus, listen, true).await;
    warn_heard(&heard);
    heard_to_the_end(&heard)?;
    let mut nodes = Vec::new();
    for node in &heard.nodes {
        nodes.push(ask(bus.name(), node, timeline, config).await);
    }
    Ok(nodes)
}

async fn ask(
    bus: &str,
    heard: &HeardNode,
    timeline: &Timeline,
    config: &ClientConfig,
) -> NodeSchedule {
    let id = heard.member.node.0.0;
    let answer = u8::try_from(id)
        .ok()
        .and_then(CanNodeId::new)
        .ok_or_else(|| anyhow!("{id} is no node id of a CAN bus"));
    let answer = match answer {
        Ok(node) => read_node(config.clone().can(bus, node), timeline).await,
        Err(e) => Err(e),
    };
    let node = u8::try_from(id).unwrap_or(u8::MAX);
    answer.map_or_else(
        |e| NodeSchedule {
            node,
            verdict: Verdict::Unreadable(format!("{e:#}")),
            sending: None,
            slots: Vec::new(),
        },
        |(verdict, sending, slots)| NodeSchedule {
            node,
            verdict,
            sending,
            slots,
        },
    )
}

async fn read_node(
    config: ClientConfig,
    timeline: &Timeline,
) -> Result<(Verdict, Option<String>, Vec<SlotRow>)> {
    let device = DynClient::from_config(config)
        .connect()
        .await
        .context("connecting")?;
    let bundle = device
        .device_introspect()
        .ok_or_else(|| anyhow!("it sends no introspection data"))?
        .api_bundle
        .clone();
    let root = DynResource::root(bundle);
    let Some(level) = find_trait(root, 0)? else {
        return Ok((Verdict::NoTrait, None, Vec::new()));
    };
    let cmd = device.cmd();
    let hash: ScheduleHash = read(&level.child("hash")?, cmd).await?;
    let sending: Sending = read(&level.child("sending")?, cmd).await?;
    let array = level.child("slots")?;
    let mut slots = Vec::new();
    for index in array.valid_indices(cmd).await?.iter() {
        let report: SlotReport = read(&array.index(index)?, cmd).await?;
        slots.push(SlotRow::from(report));
    }
    let verdict = if hash.0 == timeline.hash {
        Verdict::Same
    } else {
        Verdict::Differs(hash.0)
    };
    Ok((verdict, Some(sending_text(sending)), slots))
}

/// The first level under `resource` that is a `SlotSchedule`.
fn find_trait(resource: DynResource, depth: usize) -> Result<Option<DynResource>> {
    let bundle = resource.bundle().clone();
    if let DynResourceKind::Level(level) = resource.kind()?
        && level.trait_name == TRAIT_NAME
        && level.crate_name(&bundle)? == TRAIT_CRATE
    {
        return Ok(Some(resource));
    }
    if depth == DEPTH_MAX {
        return Ok(None);
    }
    let children = resource.children().to_vec();
    for item in &children {
        if !matches!(item.kind, ApiItemKindOwned::Trait { .. }) {
            continue;
        }
        let child = resource.child(&item.ident)?;
        if child.is_omitted() || matches!(child.kind()?, DynResourceKind::Array(_)) {
            continue;
        }
        if let Some(found) = find_trait(child, depth + 1)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// Reads the property `resource` as the type of this build.
async fn read<T>(resource: &DynResource, cmd: &Commander) -> Result<T>
where
    T: for<'i> DeserializeShrinkWrap<'i>,
{
    let path = resource.path();
    let DynResourceKind::Property { ty, .. } = resource.kind()? else {
        bail!("'{path}' is not a property");
    };
    let value: ValueOwned = resource
        .read(cmd)
        .await
        .with_context(|| format!("'{path}'"))?;
    let bytes = value.ser_shrink_wrap_dyn(ty, resource.bundle())?;
    T::from_ww_bytes(&bytes).map_err(|e| anyhow!("'{path}': {e:?}"))
}

fn sending_text(sending: Sending) -> String {
    match sending {
        Sending::Slots => "slots".to_owned(),
        Sending::Ordinary(cause) => format!("ordinary frames: {}", cause_text(cause)),
        Sending::Unknown(n) => format!("<unknown {n}>"),
    }
}

fn cause_text(cause: Cause) -> Cow<'static, str> {
    let known = match cause {
        Cause::Waiting => "it waits for the start of a cycle",
        Cause::BusUnknown => "it does not know the bit rates of the bus",
        Cause::NoNodeId => "it has no node id",
        Cause::OtherFormat => "its frames are not of the format of the schedule",
        Cause::NoRateSwitch => "its CAN FD frames do not switch to the data bit rate",
        Cause::TooSlow => "the bus is slower than the schedule allows",
        Cause::TooManySlots => "it has more slots than its firmware has room for",
        Cause::NoClock => "its clock does not have the time of the bus",
        Cause::ClockOff => "its clock may be too far from the time of the bus",
        Cause::Unknown(n) => return format!("<unknown {n}>").into(),
    };
    known.into()
}

fn print_nodes(timeline: &Timeline, nodes: &[NodeSchedule]) {
    if nodes.is_empty() {
        println!("No nodes heard");
        return;
    }
    let rows = nodes.iter().map(|node| {
        let table = match &node.verdict {
            Verdict::Same => style("same".to_owned()).green(),
            Verdict::Differs(hash) => style(format!("differs: {hash:016x}")).red(),
            Verdict::NoTrait => style("no SlotSchedule trait".to_owned()).red(),
            Verdict::Unreadable(why) => style(crate::untrusted::escape(why).to_string()).red(),
        };
        let sending = node.sending.clone().unwrap_or_else(|| "-".to_owned());
        vec![node.node.to_string(), table.to_string(), sending]
    });
    print_table(&["NODE", "TABLE", "SENDING"], rows.collect());

    let rows = nodes.iter().flat_map(|node| {
        node.slots.iter().map(|slot| {
            // the place in the table names the slot only when the tables are the same
            let what = node
                .verdict
                .is_same()
                .then(|| timeline.slots.get(usize::from(slot.slot)))
                .flatten()
                .map_or_else(|| "-".to_owned(), |known| known.item.clone());
            let counts = [
                slot.sent,
                slot.late,
                slot.empty,
                slot.skipped,
                slot.not_sent,
                slot.delayed,
            ];
            let mut row = vec![
                node.node.to_string(),
                format!("{} µs", slot.start.get()),
                what,
            ];
            row.extend(counts.map(|count| count.to_string()));
            row
        })
    });
    let rows: Vec<_> = rows.collect();
    if !rows.is_empty() {
        println!();
        let header = [
            "NODE", "START", "ITEM", "SENT", "LATE", "EMPTY", "SKIPPED", "NOT SENT", "DELAYED",
        ];
        print_table(&header, rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timeline() -> Timeline {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/chorus_bus_api");
        Timeline::load(&path, None).expect("a bus API with a schedule")
    }

    #[test]
    fn a_cycle_is_drawn_from_the_bus_api() {
        let timeline = timeline();
        // fourteen joints, one slot each
        assert_eq!(timeline.slots.len(), 14);
        assert_eq!(timeline.jitter.get(), 72);
        assert_eq!(timeline.jitter_foreign.get(), 524);
        let bar = timeline.bar();
        assert_eq!(bar.chars().count(), 72);
        assert!(bar.starts_with('h') && bar.ends_with('.'), "{bar}");
        let text = timeline.text();
        assert!(text.contains("leg[3] #2 sends leg.angle"), "{text}");
        assert!(text.contains("spine #1 sends spine.angle"), "{text}");
    }
}
