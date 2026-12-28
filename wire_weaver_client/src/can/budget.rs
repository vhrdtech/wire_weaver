//! The load of a CAN bus, computed from its bus API (`#[chorus_bus]`) before any board exists: heartbeats, time syncs,
//! syncs, writes to groups and published items, each alone and all together, at each bit rate.
//!
//! The bus API says who is on the bus and how long the messages are, but not how often they are sent. The [Traffic]
//! says that. What it leaves out is listed in [Budget::uncounted], never guessed. The one exception is a `schedule!`:
//! it says that each node of its groups publishes each of its items once in each period, so these are counted without
//! a rate, and a rate for one of them in [Traffic::publishes] adds nothing for the nodes that have a slot.
//!
//! The messages are the real ones, framed as the bus link frames them, and [frame_time](super::frame_time) times the
//! frames. Three things make the result an upper bound:
//!
//! - A value counts with the most bytes its type can take, and [Load::worst] with the most stuff bits.
//! - A board that serves two roles counts as two nodes, unless [Traffic::nodes_total] says how many there are.
//! - On CAN FD, each message has its own frames, though a sender may put several into one.
//!
//! A request that [is repeated](super::bus_client::BusRequest::repeat) is sent that many times more often: give it a
//! rate that says so.
//!
//! Requests with replies (calls, reads, writes with a `seq`), link sessions and frames sent again after an error are
//! not counted: the limit leaves the room for them.

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use wire_weaver::prelude::{SerializeShrinkWrapOwned, UNib32};
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use ww_chorus::{ChorusMessageOwned, ChorusTargetOwned, SyncPointIndex, SyncSeq};
use ww_client_server::ResourceIndex;
use ww_link::Kind;
use ww_self::bus_schedule::BusPlan;
use ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, BusApiOwned, BusGroupOwned,
    Multiplicity, PropertyAccess, TypeOwned, value_size,
};
use ww_si::origins::UnixMicros;
use ww_si::prefix::{Milli, One};
use ww_si::units::{Frame, Hertz, Item};
use ww_si::{Bytes, Fixed, Ppm};
use ww_version::GlobalTypeId;

use super::frame_time::{typical, worst_case};
use super::{BitRate, BusBitRates, CanFormat, TxFramer};

/// How often something is sent.
pub type Rate = Fixed<Hertz, Milli, u32>;

/// A number of nodes.
pub type NodeCount = Fixed<Item, One, u32>;

/// The part of the time a bus is busy. It is above 1 when the traffic does not fit.
pub type Share = Ppm<u64>;

/// The length of a heartbeat and of a time sync.
const FIXED_MESSAGE_LEN: usize = 8;

/// The longest message that is counted.
const MESSAGE_LEN_MAX: usize = u16::MAX as usize;

/// The bit rates to compare when nobody asks for others: classic CAN, then CAN FD.
pub const COMMON_BIT_RATES: [BusBitRates; 6] = [
    classic(125_000),
    classic(250_000),
    classic(500_000),
    classic(1_000_000),
    fd(500_000, 2_000_000),
    fd(1_000_000, 5_000_000),
];

const fn classic(nominal: u32) -> BusBitRates {
    BusBitRates {
        nominal: BitRate::new(nominal),
        data: None,
    }
}

const fn fd(nominal: u32, data: u32) -> BusBitRates {
    BusBitRates {
        nominal: BitRate::new(nominal),
        data: Some(BitRate::new(data)),
    }
}

/// How often the messages of a bus are sent, and what else its bus API does not say.
///
/// Items are named by a role or a group and the path inside the role's trait: `joint.torque`, `leg.limits.max`.
#[derive(Clone, Debug)]
pub struct Traffic {
    /// Syncs of a sync point, by its name.
    pub syncs: Vec<(String, Rate)>,
    /// Writes of a property, sent without asking for replies. Named by a group (`leg.torque`), each group of its array
    /// gets one message with a value for each member. Named by a role (`joint.torque`), every group of the role does.
    /// A role without groups, or a property whose values differ in size, takes a message for each node.
    pub writes: Vec<(String, Rate)>,
    /// The syncs and writes, by their names in [Self::syncs] and [Self::writes], that run at a shared time
    /// ([BusRequest::at](super::bus_client::BusRequest::at)): the time makes their messages longer.
    pub timed: Vec<String>,
    /// Published properties, with the rate of each node that serves the role or is in the group. A property in the
    /// bus's `schedule!` is counted once, at the schedule's rate, without being listed here.
    pub publishes: Vec<(String, Rate)>,
    /// How many nodes serve a role, by its name. A role with groups has their members unless it is listed here.
    pub nodes: Vec<(String, NodeCount)>,
    /// How many nodes are on the bus, `None` for the nodes of all roles added up.
    pub nodes_total: Option<NodeCount>,
    /// The most bytes a value of a written or published property takes, instead of the most its type can: needed for
    /// one that can grow without a limit, refused for one whose values all have the same size.
    pub sizes: Vec<(String, Bytes<u32>)>,
    /// Heartbeats of each node.
    pub heartbeat: Rate,
    /// Time syncs of the bus's time leader, 0 for a bus without one.
    pub time_sync: Rate,
}

impl Default for Traffic {
    /// Heartbeats and time syncs at their default rates, and nothing else.
    fn default() -> Self {
        Traffic {
            syncs: Vec::new(),
            writes: Vec::new(),
            timed: Vec::new(),
            publishes: Vec::new(),
            nodes: Vec::new(),
            nodes_total: None,
            sizes: Vec::new(),
            heartbeat: Rate::new(1000),
            time_sync: Rate::new(1_000_000 / u32::from(ww_chorus::time::PERIOD.get())),
        }
    }
}

/// What kind of message an [ItemLoad] is of.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MessageType {
    /// A node's sign of life.
    Heartbeat,
    /// The time leader's time.
    TimeSync,
    /// A sync of a sync point.
    Sync,
    /// One message with a value for each member of a group.
    WriteEach,
    /// A write to one node.
    Write,
    /// A node's own update of an item.
    Publish,
}

impl fmt::Display for MessageType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            MessageType::Heartbeat => "heartbeat",
            MessageType::TimeSync => "time sync",
            MessageType::Sync => "sync",
            MessageType::WriteEach => "write each",
            MessageType::Write => "write",
            MessageType::Publish => "publish",
        })
    }
}

/// The load of a bus, see the [module docs](self).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Budget {
    /// The messages that are counted.
    pub items: Vec<ItemLoad>,
    /// All of them together, for each bit rate in the order they were given.
    pub totals: Vec<Total>,
    /// What the bus API declares and the [Traffic] gives no number for.
    pub uncounted: Vec<Uncounted>,
}

/// The load of one kind of message about one item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemLoad {
    /// The sync point or the item, `leg.torque`; empty for heartbeats and time syncs.
    pub name: String,
    /// What is sent.
    pub message: MessageType,
    /// Messages of all senders together.
    pub rate: Fixed<Hertz, Milli, u64>,
    /// The length of a message, before it is split into frames.
    pub size: Bytes<u32>,
    /// The load at each bit rate, in the order they were given.
    pub loads: Vec<Load>,
}

/// The load of an item at one bit rate.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Load {
    /// The frames of one message.
    pub frames: Fixed<Frame, One, u32>,
    /// With the most stuff bits a frame can need.
    pub worst: Share,
    /// With the stuff bits of random data, for messages of the same length.
    pub typical: Share,
}

/// The load of all items at one bit rate.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Total {
    /// The bit rate.
    pub rates: BusBitRates,
    /// The worst cases added up.
    pub worst: Share,
    /// The typical loads added up.
    pub typical: Share,
    /// The worst case is within the limit.
    pub fits: bool,
}

/// Something the bus API declares that is missing from a [Budget].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uncounted {
    /// The sync point, the item or the role.
    pub name: String,
    /// The number that is not known.
    pub missing: Missing,
}

/// A number the bus API lacks.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Missing {
    /// How often the sync point is synced ([Traffic::syncs]).
    SyncRate,
    /// How often the staged property is written ([Traffic::writes]).
    WriteRate,
    /// How many nodes serve the role ([Traffic::nodes]): their heartbeats are not counted.
    Nodes,
}

/// A [Budget] can't be computed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BudgetError {
    /// The API is not one of a bus.
    #[error("{0} is not a bus API: its root is no #[chorus_bus]")]
    NotABus(String),
    /// A name that the bus API doesn't have.
    #[error("the bus API has no {what} `{name}`, only: {}", known.join(", "))]
    Unknown {
        /// What was looked for.
        what: &'static str,
        /// The name.
        name: String,
        /// The names there are.
        known: Vec<String>,
    },
    /// The item is no property.
    #[error("`{0}` is not a property: only properties are written and published")]
    NotAProperty(String),
    /// Resource arrays have no name here.
    #[error("`{0}` is in a resource array, which a budget can't count yet")]
    Array(String),
    /// A write of a property that can only be read.
    #[error("`{0}` can't be written, it is read only")]
    ReadOnly(String),
    /// A published property that can only be written.
    #[error("`{0}` can't be published, it is write only")]
    WriteOnly(String),
    /// Nobody said how many nodes serve a role.
    #[error("the bus API has no groups of role `{0}`: say how many nodes serve it")]
    NodesUnknown(String),
    /// A value can grow without a limit.
    #[error("the type of `{0}` has no maximum size: say how many bytes a value takes at most")]
    SizeUnknown(String),
    /// The size of a value that has only one.
    #[error("every value of `{0}` has the same size: leave the size out")]
    SizeFixed(String),
    /// One thing has two numbers.
    #[error("the {what} of `{name}` is given twice")]
    GivenTwice {
        /// What the numbers are.
        what: &'static str,
        /// What they are of.
        name: String,
    },
    /// Something that runs at a shared time is not sent.
    #[error("`{0}` can't run at a shared time: no sync or write of that name has a rate")]
    TimedNotSent(String),
    /// A role that messages can't name. `#[chorus_bus]` refuses one.
    #[error("the trait of role `{0}` has no `ww_global` id, which is how a message names it")]
    RoleWithoutId(String),
    /// A message that is too long for the bus link.
    #[error("a message about `{name}` can't be sent: {reason}")]
    Message {
        /// What the message is about.
        name: String,
        /// Why not.
        reason: String,
    },
    /// A bit rate of 0.
    #[error("a bit rate is above 0")]
    BitRateZero,
    /// The API model is malformed, or misses a definition.
    #[error("can't read the API model")]
    Model(#[source] anyhow::Error),
}

/// The load that `traffic` puts on the bus of `bundle` at each of `rates`. A bit rate fits when the worst case is at
/// most `limit`.
///
/// `bundle` went through [prepare](ww_self::generics::prepare).
///
/// # Errors
///
/// `bundle` is not a bus API, `traffic` names something it does not have or leaves out a number that something in it
/// needs, or a bit rate is 0.
pub fn compute(
    bundle: &ApiBundleOwned,
    traffic: &Traffic,
    rates: &[BusBitRates],
    limit: Share,
) -> Result<Budget, BudgetError> {
    let zero = |rate: BitRate| rate.get() == 0;
    if rates
        .iter()
        .any(|rates| zero(rates.nominal) || rates.data.is_some_and(zero))
    {
        return Err(BudgetError::BitRateZero);
    }
    let bus = Bus::new(bundle, traffic)?;
    let mut items = Vec::new();
    for message in bus.messages(traffic)? {
        items.push(message.load(rates)?);
    }
    let totals = rates.iter().enumerate().map(|(index, rates)| {
        let sum = |part: fn(&Load) -> Share| {
            let parts = items.iter().map(|item| part(&item.loads[index]).get());
            Share::new(parts.fold(0, u64::saturating_add))
        };
        let worst = sum(|load| load.worst);
        Total {
            rates: *rates,
            worst,
            typical: sum(|load| load.typical),
            fits: worst <= limit,
        }
    });
    Ok(Budget {
        totals: totals.collect(),
        uncounted: bus.uncounted(traffic)?,
        items,
    })
}

/// A message that is sent at a rate.
struct Message {
    name: String,
    message: MessageType,
    /// Messages of all senders, in mHz.
    rate: u64,
    bytes: Vec<u8>,
}

impl Message {
    fn new(
        name: &str,
        message: MessageType,
        rate: Rate,
        senders: u32,
        content: &ChorusMessageOwned,
    ) -> Result<Self, BudgetError> {
        let bytes = content
            .to_ww_bytes_owned()
            .map_err(|e| BudgetError::Message {
                name: name.to_owned(),
                reason: format!("{e:?}"),
            })?;
        Ok(Message {
            name: name.to_owned(),
            message,
            rate: u64::from(rate.get()) * u64::from(senders),
            bytes,
        })
    }

    /// A heartbeat or a time sync: only its length counts.
    fn fixed(message: MessageType, rate: Rate, senders: u32) -> Self {
        Message {
            name: String::new(),
            message,
            rate: u64::from(rate.get()) * u64::from(senders),
            bytes: vec![0; FIXED_MESSAGE_LEN],
        }
    }

    fn load(self, rates: &[BusBitRates]) -> Result<ItemLoad, BudgetError> {
        let loads: Result<Vec<Load>, BudgetError> =
            rates.iter().map(|rates| self.load_at(*rates)).collect();
        Ok(ItemLoad {
            loads: loads?,
            size: Bytes::new(u32::try_from(self.bytes.len()).unwrap_or(u32::MAX)),
            rate: Fixed::new(self.rate),
            message: self.message,
            name: self.name,
        })
    }

    fn load_at(&self, rates: BusBitRates) -> Result<Load, BudgetError> {
        let format = match rates.data {
            Some(_) => CanFormat::Fd { rate_switch: true },
            None => CanFormat::Classic,
        };
        let frames = TxFramer::new(format)
            .frames(Kind::Data1 as u8, &self.bytes)
            .map_err(|reason| BudgetError::Message {
                name: self.name.clone(),
                reason,
            })?;
        let time = |of: fn(bool, usize, BusBitRates) -> Duration| -> Duration {
            let frames = frames.iter();
            frames
                .map(|(_, frame)| of(true, frame.data().len(), rates))
                .sum()
        };
        Ok(Load {
            frames: Fixed::new(u32::try_from(frames.len()).unwrap_or(u32::MAX)),
            worst: share(self.rate, time(worst_case)),
            typical: share(self.rate, time(typical)),
        })
    }
}

/// The part of a second that `rate` mHz of messages of `time` each take, rounded up.
fn share(rate: u64, time: Duration) -> Share {
    // mHz times ns is 10⁻¹² of the time, a ppm 10⁻⁶
    let parts = u128::from(rate) * time.as_nanos();
    Share::new(u64::try_from(parts.div_ceil(1_000_000)).unwrap_or(u64::MAX))
}

/// An item of the schedule, as `leg.angle`, and how often each of its nodes publishes it.
struct Scheduled {
    name: String,
    rate: Rate,
}

/// A role of the bus.
struct Role<'a> {
    item: &'a ApiItemOwned,
    level: &'a ApiLevelOwned,
    groups: Vec<&'a BusGroupOwned>,
    /// How many nodes serve it, when known.
    nodes: Option<u32>,
}

/// A property of a role, as a name says it.
struct Property<'a> {
    role: &'a Role<'a>,
    /// The group of the name, `None` when it names the role.
    group: Option<&'a BusGroupOwned>,
    /// The name inside the role.
    item: &'a str,
    /// Resource ids inside the role's trait.
    path: Vec<u32>,
    ty: &'a TypeOwned,
    access: PropertyAccess,
}

/// A property by the ids of its role and of its path.
type PropertyKey = (u32, Vec<u32>);

impl Property<'_> {
    fn key(&self) -> PropertyKey {
        (self.role.item.id.0, self.path.clone())
    }

    /// The nodes of the group, or of the role.
    fn nodes(&self) -> Result<u32, BudgetError> {
        match self.group {
            Some(group) => Ok(members(group)),
            None => self
                .role
                .nodes
                .ok_or_else(|| BudgetError::NodesUnknown(self.role.item.ident.clone())),
        }
    }

    fn trait_gid(&self) -> Result<GlobalTypeId, BudgetError> {
        let id = self.role.level.compact_id;
        let id = id.ok_or_else(|| BudgetError::RoleWithoutId(self.role.item.ident.clone()))?;
        Ok(GlobalTypeId::new(id.0))
    }

    fn resource_path(&self) -> Vec<ResourceIndex> {
        self.path.iter().map(|id| resource(*id)).collect()
    }
}

fn resource(id: u32) -> ResourceIndex {
    ResourceIndex::new(UNib32(id))
}

/// The members of all groups of an array.
fn members(group: &BusGroupOwned) -> u32 {
    group.count.0.saturating_mul(group.members.0)
}

struct Bus<'a> {
    bundle: &'a ApiBundleOwned,
    api: &'a BusApiOwned,
    roles: Vec<Role<'a>>,
    nodes_total: Option<u32>,
    timed: &'a [String],
}

impl<'a> Bus<'a> {
    fn new(bundle: &'a ApiBundleOwned, traffic: &'a Traffic) -> Result<Self, BudgetError> {
        let Some(api) = &bundle.bus else {
            return Err(BudgetError::NotABus(bundle.root.trait_name.clone()));
        };
        let mut roles = Vec::new();
        for item in &bundle.root.items {
            if !matches!(item.kind, ApiItemKindOwned::Trait { .. }) {
                continue;
            }
            let groups: Vec<_> = api.groups.iter().filter(|g| g.role == item.id).collect();
            let grouped = groups.iter().map(|group| members(group));
            roles.push(Role {
                item,
                level: item.get_as_level(bundle).map_err(BudgetError::Model)?,
                nodes: (!groups.is_empty()).then(|| grouped.fold(0, u32::saturating_add)),
                groups,
            });
        }
        for (at, (name, count)) in traffic.nodes.iter().enumerate() {
            if traffic.nodes[..at].iter().any(|(other, _)| other == name) {
                return Err(BudgetError::GivenTwice {
                    what: "number of nodes",
                    name: name.clone(),
                });
            }
            let Some(index) = roles.iter().position(|role| role.item.ident == *name) else {
                let known = roles.iter().map(|role| role.item.ident.clone());
                return Err(unknown("role", name, known.collect()));
            };
            roles[index].nodes = Some(count.get());
        }
        for name in &traffic.timed {
            let mut sent = traffic.syncs.iter().chain(&traffic.writes);
            if !sent.any(|(sent, _)| sent == name) {
                return Err(BudgetError::TimedNotSent(name.clone()));
            }
        }
        Ok(Bus {
            bundle,
            api,
            roles,
            nodes_total: traffic.nodes_total.map(Fixed::get),
            timed: &traffic.timed,
        })
    }

    /// The property that `name` says, `leg.limits.max`.
    fn property<'s>(&'s self, name: &'s str) -> Result<Property<'s>, BudgetError> {
        let (first, item) = name.split_once('.').unwrap_or((name, ""));
        let group = self.api.groups.iter().find(|group| group.ident == first);
        let role = self.roles.iter().find(|role| match group {
            Some(group) => role.item.id == group.role,
            None => role.item.ident == first,
        });
        let Some(role) = role else {
            let groups = self.api.groups.iter().map(|group| group.ident.clone());
            let roles = self.roles.iter().map(|role| role.item.ident.clone());
            return Err(unknown(
                "group or role",
                first,
                groups.chain(roles).collect(),
            ));
        };
        let mut level = role.level;
        let mut path = Vec::new();
        let mut parts = item.split('.').peekable();
        while let Some(part) = parts.next() {
            let Some(found) = level.items.iter().find(|item| item.ident == part) else {
                let known = level.items.iter().map(|item| item.ident.clone());
                return Err(unknown("item", name, known.collect()));
            };
            if !matches!(found.multiplicity, Multiplicity::Flat) {
                return Err(BudgetError::Array(name.to_owned()));
            }
            path.push(found.id.0);
            match &found.kind {
                ApiItemKindOwned::Property { ty, access, .. } if parts.peek().is_none() => {
                    return Ok(Property {
                        role,
                        group,
                        item,
                        path,
                        ty,
                        access: *access,
                    });
                }
                ApiItemKindOwned::Trait { .. } if parts.peek().is_some() => {
                    level = found
                        .get_as_level(self.bundle)
                        .map_err(BudgetError::Model)?;
                }
                _ => break,
            }
        }
        Err(BudgetError::NotAProperty(name.to_owned()))
    }

    fn messages(&self, traffic: &Traffic) -> Result<Vec<Message>, BudgetError> {
        let mut sizes = HashMap::new();
        for (name, size) in &traffic.sizes {
            let property = self.property(name)?;
            if value_size::is_fixed(self.bundle, property.ty).map_err(BudgetError::Model)? {
                return Err(BudgetError::SizeFixed(name.clone()));
            }
            let size = usize::try_from(size.get()).unwrap_or(usize::MAX);
            if sizes.insert(property.key(), size).is_some() {
                return Err(BudgetError::GivenTwice {
                    what: "size",
                    name: name.clone(),
                });
            }
        }
        let mut messages = Vec::new();
        let nodes = self.nodes_total.unwrap_or_else(|| {
            let nodes = self.roles.iter().filter_map(|role| role.nodes);
            nodes.fold(0, u32::saturating_add)
        });
        if nodes != 0 && traffic.heartbeat.get() != 0 {
            messages.push(Message::fixed(
                MessageType::Heartbeat,
                traffic.heartbeat,
                nodes,
            ));
        }
        if traffic.time_sync.get() != 0 {
            messages.push(Message::fixed(MessageType::TimeSync, traffic.time_sync, 1));
        }
        for (name, rate) in &traffic.syncs {
            messages.push(self.sync(name, *rate)?);
        }
        for (name, rate) in &traffic.writes {
            self.write(name, *rate, &sizes, &mut messages)?;
        }
        let scheduled = self.scheduled()?;
        for item in &scheduled {
            messages.push(self.publish(&item.name, item.rate, &sizes)?);
        }
        for (name, rate) in &traffic.publishes {
            if let Some(message) = self.publish_outside(name, *rate, &sizes, &scheduled)? {
                messages.push(message);
            }
        }
        Ok(messages)
    }

    /// The items of the bus API's schedule: each is published once in each period, by every node of its groups.
    fn scheduled(&self) -> Result<Vec<Scheduled>, BudgetError> {
        let plan = BusPlan::new(self.bundle, &self.bundle.root.items, self.api);
        let Some(plan) = plan.map_err(BudgetError::Model)? else {
            return Ok(Vec::new());
        };
        // one publication in each period, in mHz
        let every = plan.every.get().max(1);
        let rate = Rate::new(1_000_000_000_u32.div_ceil(every));
        let items = plan.items.into_iter().map(|item| Scheduled {
            name: item.name,
            rate,
        });
        Ok(items.collect())
    }

    /// The publications that `name` adds to those of the `scheduled` items: a node publishes such a property in its
    /// slot, so it is not counted a second time. `None` when every node of `name` has a slot for it.
    fn publish_outside(
        &self,
        name: &str,
        rate: Rate,
        sizes: &HashMap<PropertyKey, usize>,
        scheduled: &[Scheduled],
    ) -> Result<Option<Message>, BudgetError> {
        let property = self.property(name)?;
        let key = property.key();
        let mut slotted = 0u32;
        for item in scheduled {
            let item = self.property(&item.name)?;
            let is_same_group = match (property.group, item.group) {
                (Some(named), Some(group)) => named.ident == group.ident,
                _ => true,
            };
            if item.key() == key && is_same_group {
                slotted = slotted.saturating_add(item.nodes()?);
            }
        }
        // also checks the name, its access and its size
        let message = self.publish(name, rate, sizes)?;
        if slotted == 0 {
            return Ok(Some(message));
        }
        let others = property.nodes()?.saturating_sub(slotted);
        Ok((others != 0).then(|| Message {
            rate: u64::from(rate.get()) * u64::from(others),
            ..message
        }))
    }

    /// `request` as it is sent under `name`: with the shared time it runs at, if any.
    fn request(&self, name: &str, request: ChorusMessageOwned) -> ChorusMessageOwned {
        if !self.timed.iter().any(|timed| timed == name) {
            return request;
        }
        ChorusMessageOwned::At {
            seq: UNib32(0),
            // every time has the same length
            t: UnixMicros::from_raw(0),
            inner: Box::new(request),
        }
    }

    fn sync(&self, name: &str, rate: Rate) -> Result<Message, BudgetError> {
        let points = &self.api.sync_points;
        let index = points.iter().position(|point| point.ident == name);
        let Some(index) = index.and_then(|index| u32::try_from(index).ok()) else {
            let known = points.iter().map(|point| point.ident.clone());
            return Err(unknown("sync point", name, known.collect()));
        };
        let content = ChorusMessageOwned::Sync {
            seq: UNib32(0),
            point: SyncPointIndex::new(UNib32(index)),
            n: SyncSeq::new(0),
        };
        let content = self.request(name, content);
        Message::new(name, MessageType::Sync, rate, 1, &content)
    }

    fn write(
        &self,
        name: &str,
        rate: Rate,
        sizes: &HashMap<PropertyKey, usize>,
        out: &mut Vec<Message>,
    ) -> Result<(), BudgetError> {
        let property = self.property(name)?;
        if !matches!(
            property.access,
            PropertyAccess::ReadWrite { .. } | PropertyAccess::WriteOnly
        ) {
            return Err(BudgetError::ReadOnly(name.to_owned()));
        }
        let groups = match property.group {
            Some(group) => vec![group],
            None => property.role.groups.clone(),
        };
        let each = value_size::each(self.bundle, property.ty).map_err(BudgetError::Model)?;
        if let Some(each) = each
            && !groups.is_empty()
        {
            for group in groups {
                let given = name;
                let name = format!("{}.{}", group.ident, property.item);
                let members = usize::try_from(group.members.0).unwrap_or(usize::MAX);
                let content = ChorusMessageOwned::WriteEach {
                    seq: UNib32(0),
                    target: match property.path.as_slice() {
                        [item] => ChorusTargetOwned::GroupItem(resource(*item)),
                        _ => ChorusTargetOwned::GroupPath(property.resource_path()),
                    },
                    values: zeros(&name, each.saturating_mul(members))?,
                };
                let content = self.request(given, content);
                let kind = MessageType::WriteEach;
                out.push(Message::new(&name, kind, rate, group.count.0, &content)?);
            }
            return Ok(());
        }
        let trait_gid = property.trait_gid()?;
        let content = ChorusMessageOwned::Write {
            seq: UNib32(0),
            target: match property.path.as_slice() {
                [item] => ChorusTargetOwned::Item {
                    trait_gid,
                    item: resource(*item),
                },
                _ => ChorusTargetOwned::Path {
                    trait_gid,
                    path: property.resource_path(),
                },
            },
            data: self.value(name, &property, sizes)?,
        };
        let content = self.request(name, content);
        let nodes = property.nodes()?;
        out.push(Message::new(
            name,
            MessageType::Write,
            rate,
            nodes,
            &content,
        )?);
        Ok(())
    }

    fn publish(
        &self,
        name: &str,
        rate: Rate,
        sizes: &HashMap<PropertyKey, usize>,
    ) -> Result<Message, BudgetError> {
        let property = self.property(name)?;
        if matches!(property.access, PropertyAccess::WriteOnly) {
            return Err(BudgetError::WriteOnly(name.to_owned()));
        }
        let trait_gid = property.trait_gid()?;
        let data = self.value(name, &property, sizes)?;
        let content = match property.path.as_slice() {
            [item] => ChorusMessageOwned::Publish {
                trait_gid,
                item: resource(*item),
                data,
            },
            _ => ChorusMessageOwned::PublishPath {
                trait_gid,
                path: property.resource_path(),
                data,
            },
        };
        let nodes = property.nodes()?;
        Message::new(name, MessageType::Publish, rate, nodes, &content)
    }

    /// Data as long as the longest value of `property`.
    fn value(
        &self,
        name: &str,
        property: &Property<'_>,
        sizes: &HashMap<PropertyKey, usize>,
    ) -> Result<TailBytesOwned, BudgetError> {
        let len = match sizes.get(&property.key()) {
            Some(len) => *len,
            None => value_size::max(self.bundle, property.ty)
                .map_err(BudgetError::Model)?
                .ok_or_else(|| BudgetError::SizeUnknown(name.to_owned()))?,
        };
        zeros(name, len)
    }

    fn uncounted(&self, traffic: &Traffic) -> Result<Vec<Uncounted>, BudgetError> {
        let mut uncounted = Vec::new();
        for point in &self.api.sync_points {
            if !traffic.syncs.iter().any(|(name, _)| *name == point.ident) {
                uncounted.push(Uncounted {
                    name: point.ident.clone(),
                    missing: Missing::SyncRate,
                });
            }
        }
        let mut written = Vec::new();
        for (name, _) in &traffic.writes {
            let property = self.property(name)?;
            written.push((property.key(), property.group.map(|group| &group.ident)));
        }
        let staged = self.api.sync_points.iter().flat_map(|point| &point.staged);
        for item in staged {
            let Some(role) = self.roles.iter().find(|role| role.item.id == item.role) else {
                continue;
            };
            let path: Vec<u32> = item.path.iter().map(|id| id.0).collect();
            let inside = self.item_name(role, &path)?;
            let key = (item.role.0, path);
            let is_written = |group: Option<&String>| {
                let mut writes = written.iter().filter(|(of, _)| *of == key);
                writes.any(|(_, to)| to.is_none() || *to == group)
            };
            // a write to the role reaches every group of it
            let mut targets: Vec<Option<&String>> =
                role.groups.iter().map(|group| Some(&group.ident)).collect();
            if targets.is_empty() {
                targets.push(None);
            }
            for target in targets {
                let missing = Uncounted {
                    name: format!("{}.{inside}", target.unwrap_or(&role.item.ident)),
                    missing: Missing::WriteRate,
                };
                // two sync points may stage one item
                if !is_written(target) && !uncounted.contains(&missing) {
                    uncounted.push(missing);
                }
            }
        }
        if self.nodes_total.is_none() && traffic.heartbeat.get() != 0 {
            let unknown = self.roles.iter().filter(|role| role.nodes.is_none());
            uncounted.extend(unknown.map(|role| Uncounted {
                name: role.item.ident.clone(),
                missing: Missing::Nodes,
            }));
        }
        Ok(uncounted)
    }

    /// The name of the item at `path` inside `role`.
    fn item_name(&self, role: &Role<'_>, path: &[u32]) -> Result<String, BudgetError> {
        let mut level = role.level;
        let mut names = Vec::new();
        for (depth, id) in path.iter().enumerate() {
            let item = level.items.iter().find(|item| item.id.0 == *id);
            let item = item.ok_or_else(|| {
                BudgetError::Model(anyhow::anyhow!(
                    "a sync point stages {path:?}, which `{}` doesn't have",
                    role.level.trait_name
                ))
            })?;
            names.push(item.ident.as_str());
            if depth + 1 < path.len() {
                level = item.get_as_level(self.bundle).map_err(BudgetError::Model)?;
            }
        }
        Ok(names.join("."))
    }
}

fn unknown(what: &'static str, name: &str, known: Vec<String>) -> BudgetError {
    BudgetError::Unknown {
        what,
        name: name.to_owned(),
        known,
    }
}

/// `len` bytes of data: only their number counts.
fn zeros(name: &str, len: usize) -> Result<TailBytesOwned, BudgetError> {
    if len > MESSAGE_LEN_MAX {
        return Err(BudgetError::Message {
            name: name.to_owned(),
            reason: format!("{len} bytes of data, {MESSAGE_LEN_MAX} at most"),
        });
    }
    Ok(TailBytesOwned(vec![0; len]))
}
