//! `ww bus schedule` on a live bus: the nodes that differ are named, and the counts of each slot are read.

use std::path::Path;
use std::time::Duration;

use tokio::task::{LocalSet, spawn_local};
use wire_weaver_cli::cmd::bus::schedule::{SlotRow, Timeline, Verdict, live};
use wire_weaver_client::ClientConfig;
use wire_weaver_client::can::{CanBus, CanBusConfig, CanFormat};
use ww_can_sim::{BitRate, Bus, BusConfig, NodeConfig};
use ww_chorus_api::Sending;

use crate::host::SimInterface;
use crate::node::{NO_CLOCK, Scheduled, report, serve_live, serve_plain, serve_scheduled};

fn timeline() -> Timeline {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../chorus_bus_api");
    Timeline::load(&path, None).expect("a bus API with a schedule")
}

#[tokio::test(start_paused = true)]
async fn the_nodes_that_differ_are_named_and_the_counts_are_read() {
    LocalSet::new()
        .run_until(async {
            let timeline = timeline();
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let same = Scheduled {
                hash: timeline.hash,
                sending: Sending::Slots,
                slots: vec![report(2, 700, 10), report(5, 1600, 20)],
            };
            let other = Scheduled {
                hash: timeline.hash ^ 1,
                sending: NO_CLOCK,
                slots: Vec::new(),
            };
            spawn_local(serve_scheduled(bus.clone(), 1, same));
            spawn_local(serve_scheduled(bus.clone(), 2, other));
            spawn_local(serve_plain(bus.clone(), 3));
            let host = bus.attach(NodeConfig {
                rx_fifo_len: 1000,
                ..NodeConfig::default()
            });
            let host = CanBus::attach(
                "schedule_sim",
                SimInterface(host, false),
                CanBusConfig::new(),
            )
            .expect("a free name");
            let config = ClientConfig::default().resolver(tests_common::resolver());

            let nodes = live(&host, &timeline, Duration::from_millis(2500), &config)
                .await
                .expect("the bus stays open");

            let of = |id| nodes.iter().find(|node| node.node == id).expect("heard");
            assert_eq!(nodes.len(), 3, "{nodes:?}");
            assert_eq!(of(1).verdict, Verdict::Same);
            assert_eq!(of(1).sending.as_deref(), Some("slots"));
            let counts: Vec<SlotRow> = vec![report(2, 700, 10).into(), report(5, 1600, 20).into()];
            assert_eq!(of(1).slots, counts);
            assert_eq!(of(2).verdict, Verdict::Differs(timeline.hash ^ 1));
            let why = of(2).sending.as_deref().expect("it told");
            assert!(why.contains("clock"), "{why}");
            assert_eq!(of(3).verdict, Verdict::NoTrait);
            assert!(of(3).slots.is_empty());
        })
        .await;
}

/// The node's table, its sending state and its counts are those of a `Schedule` that sends in its slot.
#[tokio::test(start_paused = true)]
async fn a_node_shows_what_its_schedule_does() {
    LocalSet::new()
        .run_until(async {
            let timeline = timeline();
            let bus = Bus::new(BusConfig::fd(BitRate::K500, BitRate::M2));
            spawn_local(serve_live(bus.clone(), 1));
            let host = bus.attach(NodeConfig {
                rx_fifo_len: 1000,
                ..NodeConfig::default()
            });
            let format = CanFormat::Fd { rate_switch: true };
            let host = CanBus::attach(
                "schedule_live_sim",
                SimInterface(host, true),
                CanBusConfig::new().format(format),
            )
            .expect("a free name");
            let config = ClientConfig::default().resolver(tests_common::resolver());

            let nodes = live(&host, &timeline, Duration::from_millis(2500), &config)
                .await
                .expect("the bus stays open");

            let [node] = &nodes[..] else {
                panic!("one node: {nodes:?}");
            };
            assert_eq!(node.verdict, Verdict::Same);
            assert_eq!(node.sending.as_deref(), Some("slots"));
            let [slot] = &node.slots[..] else {
                panic!("one slot: {node:?}");
            };
            let known = &timeline.slots[usize::from(slot.slot)];
            assert_eq!((known.item.as_str(), known.rank), ("leg.angle", 0));
            assert_eq!(slot.start, known.start);
            assert!(slot.sent > 100, "a slot in each 10 ms: {slot:?}");
            assert_eq!((slot.not_sent, slot.delayed), (0, 0), "{slot:?}");
        })
        .await;
}
