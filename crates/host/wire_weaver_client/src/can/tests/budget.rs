//! [compute] for the robot of `tests/chorus_bus_api`, against real Chorus messages and a simulated bus that carries
//! them.

use std::num::NonZeroU32;
use std::path::Path;
use std::time::Duration;

use wire_weaver::prelude::{SerializeShrinkWrapOwned, UNib32};
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::shrink_wrap::un::{U4, U23, U52};
use ww_can_sim::{BitRate, Bus, BusConfig, Frame, Id, Node, NodeConfig};
use ww_chorus::ww_chorus_api::{
    ApiHashBits, Health, Heartbeat, Mode, TimeQuality, TimeSync, TimeSyncSeq, UidHash, Uptime,
};
use ww_chorus::{ChorusMessageOwned, ChorusTargetOwned, SyncPointIndex, SyncSeq};
use ww_client_server::ResourceIndex;
use ww_link::Kind;
use ww_self::{ApiBundleOwned, ApiItemKindOwned, ApiLevelLocationOwned, ApiLevelOwned, TypeOwned};
use ww_si::origins::UnixMicros;
use ww_version::GlobalTypeId;

use crate::can::budget::{
    Budget, BudgetError, COMMON_BIT_RATES, ItemLoad, MessageType, Missing, NodeCount, Rate, Share,
    Traffic, compute,
};
use crate::can::{BusBitRates, CanFormat, TxFramer, parse_bit_rates};

/// The id of the role `Joint` in the `ww_global` ledger, and of `Imu`.
const JOINT: u32 = 517;
const IMU: u32 = 518;
/// The interframe space, in bits.
const INTERFRAME: u32 = 3;
const SECOND: Duration = Duration::from_secs(1);

fn robot() -> ApiBundleOwned {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/chorus_bus_api");
    let mut bundle = wire_weaver_core::load(&path, None, false).unwrap();
    ww_self::generics::prepare(&mut bundle).unwrap();
    bundle
}

/// The definition of the role trait `name`.
fn role<'a>(bundle: &'a mut ApiBundleOwned, name: &str) -> &'a mut ApiLevelOwned {
    let mut levels = bundle.traits.iter_mut().filter_map(|at| match at {
        ApiLevelLocationOwned::InLine { level, .. } => Some(level),
        _ => None,
    });
    levels.find(|level| level.trait_name == name).unwrap()
}

/// [robot] with a tilt that is a text.
fn talking_robot() -> ApiBundleOwned {
    let mut bundle = robot();
    let ApiItemKindOwned::Property { ty, .. } = &mut role(&mut bundle, "Imu").items[0].kind else {
        panic!("the tilt is a property");
    };
    *ty = TypeOwned::String;
    bundle
}

fn hertz(rate: u32) -> Rate {
    Rate::new(rate * 1000)
}

fn named<T>(entries: impl IntoIterator<Item = (&'static str, T)>) -> Vec<(String, T)> {
    let entries = entries.into_iter();
    entries
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
}

fn rates(text: &str) -> BusBitRates {
    parse_bit_rates(text).unwrap()
}

/// A step 500 times a second, and what the joints and two sensors send by themselves.
fn walking() -> Traffic {
    Traffic {
        syncs: named([("step", hertz(500))]),
        writes: named([("joint.torque", hertz(500)), ("leg.limits.max", hertz(10))]),
        publishes: named([("joint.angle", hertz(50)), ("imu.tilt", hertz(100))]),
        nodes: named([("imu", NodeCount::new(2))]),
        ..Traffic::default()
    }
}

fn walking_at(rates: &[BusBitRates]) -> Budget {
    compute(&robot(), &walking(), rates, Share::new(700_000)).unwrap()
}

/// The same bits in every run (xorshift32).
struct Random(u32);

impl Random {
    fn draw(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn bytes(&mut self, len: usize) -> TailBytesOwned {
        TailBytesOwned((0..len).map(|_| (self.draw() >> 24) as u8).collect())
    }
}

fn resource(id: u32) -> ResourceIndex {
    ResourceIndex::new(UNib32(id))
}

/// A message of an item of [walking], with random values.
fn message(name: &str, random: &mut Random) -> Vec<u8> {
    content(name, random).to_ww_bytes_owned().unwrap()
}

fn content(name: &str, random: &mut Random) -> ChorusMessageOwned {
    let seq = UNib32(0);
    let publish = |role, item, data| ChorusMessageOwned::Publish {
        trait_gid: GlobalTypeId::new(role),
        item: resource(item),
        data,
    };
    match name {
        "heartbeat" => ChorusMessageOwned::Heartbeat(Heartbeat {
            fixed: false,
            uptime: Uptime::new(U23::new(random.draw() >> 9).unwrap()),
            health: Health::Nominal,
            mode: Mode::Operational,
            uid_hash: UidHash((random.draw() >> 16) as u16),
            api_hash: ApiHashBits((random.draw() >> 16) as u16),
        }),
        "time sync" => ChorusMessageOwned::TimeSync(TimeSync {
            seq: TimeSyncSeq::new(U4::new(5).unwrap()),
            quality: TimeQuality::HOST,
            prev: UnixMicros::from_raw(U52::new(1_798_000_000_123_456).unwrap()),
        }),
        "step" => ChorusMessageOwned::Sync {
            seq,
            point: SyncPointIndex::new(UNib32(0)),
            n: SyncSeq::new((random.draw() >> 24) as u8),
        },
        "leg.torque" | "spine.torque" => ChorusMessageOwned::WriteEach {
            seq,
            target: ChorusTargetOwned::GroupItem(resource(0)),
            values: random.bytes(if name == "leg.torque" { 6 } else { 4 }),
        },
        "leg.limits.max" => ChorusMessageOwned::WriteEach {
            seq,
            target: ChorusTargetOwned::GroupPath(vec![resource(3), resource(0)]),
            values: random.bytes(6),
        },
        "joint.angle" | "leg.angle" | "spine.angle" => publish(JOINT, 1, random.bytes(2)),
        "imu.tilt" => publish(IMU, 0, random.bytes(2)),
        other => panic!("no message for {other}"),
    }
}

/// The name [message] knows `item` by.
fn name(item: &ItemLoad) -> String {
    match item.name.as_str() {
        "" => item.message.to_string(),
        name => name.to_owned(),
    }
}

#[test]
fn each_item_is_counted_with_its_senders() {
    let budget = walking_at(&[rates("1M")]);
    let items: Vec<_> = budget
        .items
        .iter()
        .map(|item| (name(item), item.message, item.rate.get()))
        .collect();
    let expected = [
        // four legs of three joints, a spine of two and two sensors
        ("heartbeat", MessageType::Heartbeat, 16_000),
        ("time sync", MessageType::TimeSync, 4_000),
        ("step", MessageType::Sync, 500_000),
        ("leg.torque", MessageType::WriteEach, 4 * 500_000),
        ("spine.torque", MessageType::WriteEach, 500_000),
        ("leg.limits.max", MessageType::WriteEach, 4 * 10_000),
        // the schedule's, every 10 ms from each node of its groups: the rate for `joint.angle` adds nothing
        ("leg.angle", MessageType::Publish, 12 * 100_000),
        ("spine.angle", MessageType::Publish, 2 * 100_000),
        ("imu.tilt", MessageType::Publish, 2 * 100_000),
    ];
    let expected: Vec<_> = expected
        .map(|(name, message, rate)| (name.to_owned(), message, rate))
        .into();
    assert_eq!(items, expected);
}

#[test]
fn an_item_is_as_long_as_its_message() {
    let mut random = Random(0x2022_1222);
    for item in walking_at(&[rates("1M")]).items {
        let name = name(&item);
        let bytes = message(&name, &mut random);
        assert_eq!(usize::try_from(item.size.get()), Ok(bytes.len()), "{name}");
    }
}

#[test]
fn a_request_at_a_shared_time_is_longer() {
    let traffic = Traffic {
        timed: vec!["step".to_owned(), "joint.torque".to_owned()],
        ..walking()
    };
    let budget = compute(&robot(), &traffic, &[rates("1M")], Share::new(700_000)).unwrap();
    let mut random = Random(0x2022_1222);
    for (item, now) in budget.items.iter().zip(walking_at(&[rates("1M")]).items) {
        let name = name(item);
        let content = content(&name, &mut random);
        // a write to the role is one to each of its groups
        let timed = ["step", "leg.torque", "spine.torque"].contains(&name.as_str());
        let content = match timed {
            true => ChorusMessageOwned::At {
                seq: UNib32(0),
                t: UnixMicros::from_raw(1_798_000_000_123_456),
                inner: Box::new(content),
            },
            false => content,
        };
        let len = content.to_ww_bytes_owned().unwrap().len();
        assert_eq!(usize::try_from(item.size.get()), Ok(len), "{name}");
        assert_eq!(item.loads[0].worst > now.loads[0].worst, timed, "{name}");
        assert_eq!(item.size > now.size, timed, "{name}");
    }

    let traffic = Traffic {
        timed: vec!["leg.torque".to_owned()],
        ..walking()
    };
    let error = compute(&robot(), &traffic, &[rates("1M")], Share::new(0)).unwrap_err();
    // the write is named by the role
    assert!(matches!(error, BudgetError::TimedNotSent(name) if name == "leg.torque"));
}

#[test]
fn a_message_longer_than_a_frame_takes_several() {
    let traffic = Traffic {
        publishes: named([("imu.tilt", hertz(1))]),
        nodes: named([("imu", NodeCount::new(1))]),
        // 3 bytes before the value
        sizes: named([("imu.tilt", ww_si::Bytes::new(27))]),
        ..Traffic::default()
    };
    let both = [rates("1M"), rates("1M/5M")];
    let budget = compute(&talking_robot(), &traffic, &both, Share::new(700_000)).unwrap();
    let item = budget.items.last().unwrap();
    assert_eq!(item.size.get(), 30);
    let frames: Vec<_> = item.loads.iter().map(|load| load.frames.get()).collect();
    assert_eq!(frames, [5, 1]);
}

/// The schedule adds the only rows that no rate asked for.
#[test]
fn a_bus_without_a_schedule_counts_the_rates_alone() {
    let mut bundle = robot();
    bundle.bus.as_mut().expect("a bus API").schedule = None;
    let budget = compute(&bundle, &walking(), &[rates("1M")], Share::new(700_000)).unwrap();
    let published = budget.items.iter();
    let published: Vec<_> = published
        .filter(|item| item.message == MessageType::Publish)
        .map(|item| (item.name.as_str(), item.rate.get()))
        .collect();
    assert_eq!(
        published,
        [("joint.angle", 14 * 50_000), ("imu.tilt", 2 * 100_000)]
    );
}

#[test]
fn a_scheduled_property_is_counted_once_and_needs_no_rate() {
    let budget = |publishes: Vec<(&'static str, Rate)>, nodes: Vec<(&'static str, u32)>| {
        let nodes = nodes.into_iter();
        let traffic = Traffic {
            publishes: named(publishes),
            nodes: named(nodes.map(|(name, count)| (name, NodeCount::new(count)))),
            ..Traffic::default()
        };
        let budget = compute(&robot(), &traffic, &[rates("1M")], Share::new(700_000)).unwrap();
        let published = budget.items.into_iter();
        published
            .filter(|item| item.message == MessageType::Publish)
            .map(|item| (item.name, item.rate.get()))
            .collect::<Vec<_>>()
    };
    let scheduled = [("leg.angle", 1_200_000), ("spine.angle", 200_000)];
    assert_eq!(budget(vec![], vec![]), named(scheduled));
    for name in ["joint.angle", "leg.angle", "spine.angle"] {
        let with_rate = budget(vec![(name, hertz(100))], vec![]);
        assert_eq!(with_rate, named(scheduled), "{name}");
    }
    // two nodes of the role in no group have no slot
    let others = budget(vec![("joint.angle", hertz(10))], vec![("joint", 16)]);
    let expected = [scheduled[0], scheduled[1], ("joint.angle", 2 * 10_000)];
    assert_eq!(others, named(expected));
}

/// Plays a second of [walking] on a simulated bus, and compares how long the bus was busy.
async fn check_against_the_bus(rates: BusBitRates) {
    let budget = walking_at(&[rates]);
    let sim_rate = |rate: u32| BitRate::new(NonZeroU32::new(rate).unwrap());
    let nominal = sim_rate(rates.nominal.get());
    let (bus, format) = match rates.data {
        Some(data) => (
            Bus::new(BusConfig::fd(nominal, sim_rate(data.get()))),
            CanFormat::Fd { rate_switch: true },
        ),
        None => (Bus::new(BusConfig::classic(nominal)), CanFormat::Classic),
    };
    let attach = |rx_fifo_len| {
        bus.attach(NodeConfig {
            mailboxes: 64,
            rx_fifo_len,
            ..NodeConfig::default()
        })
    };
    let monitor = attach(1 << 14);
    // the host, then the joints and sensors
    let nodes: Vec<Node> = (0..17).map(|_| attach(1)).collect();
    let mut random = Random(0x5eed_1234);

    // who sends what when: each item's messages spread evenly over the second
    let mut schedule = Vec::new();
    for (index, item) in budget.items.iter().enumerate() {
        let messages = u32::try_from(item.rate.get() / 1000).unwrap();
        let from_nodes = matches!(item.message, MessageType::Heartbeat | MessageType::Publish);
        for message in 0..messages {
            let sender = if from_nodes { 1 + message % 16 } else { 0 };
            schedule.push((SECOND * message / messages, index, sender));
        }
    }
    schedule.sort();
    let priority: Vec<u32> = budget.items.iter().map(|_| random.draw() >> 16).collect();

    for (at, index, sender) in schedule {
        let wait = at.saturating_sub(bus.now());
        if !wait.is_zero() {
            bus.sleep(wait).await;
        }
        let bytes = message(&name(&budget.items[index]), &mut random);
        // an identifier belongs to one sender
        let unique = u32::try_from(index).unwrap() * 32 + sender;
        let id = Id::extended((priority[index] << 13) | unique).unwrap();
        let frames = TxFramer::new(format).frames(Kind::Data1 as u8, &bytes);
        for (_, frame) in frames.unwrap() {
            let frame = match format {
                CanFormat::Classic => Frame::classic(id, frame.data()),
                CanFormat::Fd { rate_switch } => Frame::fd(id, frame.data(), rate_switch),
            };
            let node = &nodes[usize::try_from(sender).unwrap()];
            node.send(frame.unwrap()).await.unwrap();
        }
    }
    bus.wait_idle().await;
    assert_eq!(monitor.stats().rx_lost, 0);

    let mut busy = Duration::ZERO;
    let mut sent = 0;
    while let Some(received) = monitor.try_recv() {
        busy += received.at - received.started + nominal.bits(INTERFRAME);
        sent += 1;
    }
    let counted = budget.items.iter().map(|item| {
        let frames = u64::from(item.loads[0].frames.get());
        item.rate.get() / 1000 * frames
    });
    assert_eq!(sent, counted.sum::<u64>(), "frames at {rates:?}");

    let busy = u64::try_from(busy.as_micros()).unwrap();
    let total = budget.totals[0];
    let (worst, typical) = (total.worst.get(), total.typical.get());
    assert!(
        busy <= worst,
        "{rates:?}: {busy} ppm is over the worst case, {worst} ppm"
    );
    assert!(
        busy.abs_diff(typical) * 20 <= typical,
        "{rates:?}: {busy} ppm is far from the typical {typical} ppm"
    );
}

#[tokio::test(start_paused = true)]
async fn a_simulated_classic_bus_is_as_busy_as_computed() {
    check_against_the_bus(rates("1M")).await;
}

#[tokio::test(start_paused = true)]
async fn a_simulated_fd_bus_is_as_busy_as_computed() {
    check_against_the_bus(rates("1M/5M")).await;
}

#[test]
fn a_total_is_the_sum_of_its_items_and_fits_under_the_limit() {
    let budget = walking_at(&COMMON_BIT_RATES);
    assert_eq!(budget.totals.len(), COMMON_BIT_RATES.len());
    for (index, total) in budget.totals.iter().enumerate() {
        let loads = budget.items.iter().map(|item| item.loads[index]);
        assert_eq!(
            total.worst.get(),
            loads.clone().map(|load| load.worst.get()).sum::<u64>()
        );
        assert_eq!(
            total.typical.get(),
            loads.map(|load| load.typical.get()).sum::<u64>()
        );
        assert!(total.typical < total.worst);
        assert_eq!(total.fits, total.worst.get() <= 700_000);
    }
    let fits: Vec<bool> = budget.totals.iter().map(|total| total.fits).collect();
    // almost 4000 messages a second are more than 250 kbit/s carries
    assert_eq!(fits[..2], [false, false]);
    assert!(fits[3], "1 Mbit/s: {:?}", budget.totals[3]);

    // the limit itself fits, a millionth less does not
    let worst = budget.totals[3].worst;
    let limited = |limit| {
        let one = [COMMON_BIT_RATES[3]];
        compute(&robot(), &walking(), &one, limit).unwrap().totals[0].fits
    };
    assert!(limited(worst));
    assert!(!limited(Share::new(worst.get() - 1)));
}

#[test]
fn what_nobody_gave_a_number_for_is_listed() {
    let uncounted = |traffic: &Traffic| {
        let budget = compute(&robot(), traffic, &[rates("1M")], Share::new(700_000)).unwrap();
        let uncounted = budget.uncounted.into_iter();
        uncounted
            .map(|entry| (entry.name, entry.missing))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        uncounted(&Traffic::default()),
        named([
            ("step", Missing::SyncRate),
            ("leg.torque", Missing::WriteRate),
            ("spine.torque", Missing::WriteRate),
            ("leg.limits.max", Missing::WriteRate),
            ("spine.limits.max", Missing::WriteRate),
            ("imu", Missing::Nodes),
        ])
    );
    // a write to the role reaches both groups, one to the legs only them
    assert_eq!(
        uncounted(&walking()),
        named([("spine.limits.max", Missing::WriteRate)])
    );
    let counted = Traffic {
        nodes_total: Some(NodeCount::new(15)),
        ..Traffic::default()
    };
    assert!(!uncounted(&counted).contains(&("imu".to_owned(), Missing::Nodes)));
}

#[test]
fn a_board_with_two_roles_sends_one_heartbeat() {
    let traffic = Traffic {
        nodes_total: Some(NodeCount::new(14)),
        ..walking()
    };
    let budget = compute(&robot(), &traffic, &[rates("1M")], Share::new(700_000)).unwrap();
    assert_eq!(budget.items[0].message, MessageType::Heartbeat);
    assert_eq!(budget.items[0].rate.get(), 14_000);
}

#[test]
fn a_size_is_for_a_value_that_can_grow() {
    let publish = |bundle: &ApiBundleOwned, sizes: Vec<(&'static str, u32)>| {
        let sizes = sizes.into_iter();
        let traffic = Traffic {
            publishes: named([("imu.tilt", hertz(1))]),
            nodes: named([("imu", NodeCount::new(1))]),
            sizes: named(sizes.map(|(name, size)| (name, ww_si::Bytes::new(size)))),
            ..Traffic::default()
        };
        compute(bundle, &traffic, &[rates("1M")], Share::new(700_000))
    };
    let text = talking_robot();
    assert!(publish(&text, vec![("imu.tilt", 5)]).is_ok());
    let unknown = publish(&text, vec![]).unwrap_err();
    assert!(matches!(unknown, BudgetError::SizeUnknown(name) if name == "imu.tilt"));
    let twice = publish(&text, vec![("imu.tilt", 5), ("imu.tilt", 6)]).unwrap_err();
    assert_eq!(twice.to_string(), "the size of `imu.tilt` is given twice");
    let fixed = publish(&robot(), vec![("imu.tilt", 5)]).unwrap_err();
    assert!(matches!(fixed, BudgetError::SizeFixed(name) if name == "imu.tilt"));
}

#[test]
fn mistakes_are_refused() {
    let refused = |traffic: Traffic| {
        compute(&robot(), &traffic, &[rates("1M")], Share::new(700_000)).unwrap_err()
    };
    let write = |name| {
        refused(Traffic {
            writes: named([(name, hertz(1))]),
            ..Traffic::default()
        })
    };
    let publish = |name| {
        refused(Traffic {
            publishes: named([(name, hertz(1))]),
            ..Traffic::default()
        })
    };
    assert_eq!(
        write("arm.torque").to_string(),
        "the bus API has no group or role `arm`, only: leg, spine, joint, imu"
    );
    assert_eq!(
        write("leg.twist").to_string(),
        "the bus API has no item `leg.twist`, only: torque, angle, freeze, limits"
    );
    assert!(matches!(write("leg.angle"), BudgetError::ReadOnly(_)));
    assert!(matches!(write("leg.freeze"), BudgetError::NotAProperty(_)));
    assert!(matches!(write("leg.limits"), BudgetError::NotAProperty(_)));
    assert!(matches!(publish("imu.tilt"), BudgetError::NodesUnknown(role) if role == "imu"));
    let sync = refused(Traffic {
        syncs: named([("stop", hertz(1))]),
        ..Traffic::default()
    });
    assert_eq!(
        sync.to_string(),
        "the bus API has no sync point `stop`, only: step"
    );

    let imu = |name, count| (name, NodeCount::new(count));
    let twice = refused(Traffic {
        nodes: named([imu("imu", 2), imu("joint", 14), imu("imu", 3)]),
        ..Traffic::default()
    });
    assert_eq!(
        twice.to_string(),
        "the number of nodes of `imu` is given twice"
    );

    let mut no_id = robot();
    role(&mut no_id, "Joint").compact_id = None;
    // `#[chorus_bus]` refuses such a role, with its schedule
    no_id.bus.as_mut().expect("a bus API").schedule = None;
    let traffic = |publishes: Vec<(&'static str, Rate)>| Traffic {
        writes: named([("joint.torque", hertz(1))]),
        publishes: named(publishes),
        ..Traffic::default()
    };
    // a message to a group doesn't name the role
    let to_groups = traffic(vec![]);
    compute(&no_id, &to_groups, &[rates("1M")], Share::new(0)).unwrap();
    let published = traffic(vec![("joint.angle", hertz(1))]);
    let error = compute(&no_id, &published, &[rates("1M")], Share::new(0)).unwrap_err();
    assert!(matches!(error, BudgetError::RoleWithoutId(role) if role == "joint"));

    let mut no_bus = robot();
    no_bus.bus = None;
    let error = compute(&no_bus, &Traffic::default(), &[], Share::new(0)).unwrap_err();
    assert!(matches!(error, BudgetError::NotABus(name) if name == "Robot"));

    let still = BusBitRates {
        nominal: crate::can::BitRate::new(0),
        data: None,
    };
    let error = compute(&robot(), &Traffic::default(), &[still], Share::new(0)).unwrap_err();
    assert!(matches!(error, BudgetError::BitRateZero));
}
