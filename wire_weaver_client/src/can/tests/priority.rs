//! The order of the host's messages on a simulated bus: an urgent message passes a split one in progress (TR-35).

use wire_weaver::Priority;
use ww_can_sim::{BitRate, Bus, BusConfig, Driver, NodeConfig};
use ww_device::can::CanSource;
use ww_device::transport::{FramedRx, MessageRx, RxFramer};
use ww_link::can::{CanSender, CanStats};
use ww_link::{CanFdFraming, CanForm, CanFraming};

use super::{SimInterface, node_id};
use crate::can::{ALL, CanBus, CanBusConfig, CanFormat};

/// The longest message of the node, and the length of the split one.
const SLOT: usize = 600;

/// A node with 3 priority classes, the fewest a receiver keeps, and `N` message slots gets the urgent messages first
/// and all whole: one to itself, one to all, and between them one to another node.
async fn an_urgent_message_overtakes_a_split_one<F: CanForm, const N: usize>(
    sim: BusConfig,
    format: CanFormat,
) {
    let bus = Bus::new(sim);
    // read only once all are sent
    let node = bus.attach(NodeConfig {
        rx_fifo_len: 256,
        ..NodeConfig::default()
    });
    let watch = bus.attach(NodeConfig::default());
    let interface = SimInterface::new(
        bus.attach(NodeConfig::default()),
        format != CanFormat::Classic,
    );
    let name = format!("overtake:{format:?}:{N}");
    let host = CanBus::attach(name, interface, CanBusConfig::new().format(format)).unwrap();
    let mut assembly = vec![0u8; N * SLOT + F::FRAME_LEN];
    let source = CanSource::<_, 64, 3, F>::new(Driver::new(node), node_id(1));
    let mut rx =
        FramedRx::<_, _, RxFramer<'_, F, CanSender, N>>::with_slots(source, &mut assembly, SLOT);

    let long: Vec<u8> = (0..SLOT).map(|n| n as u8).collect();
    let (mut background, mut alarms) = (host.chorus(), host.chorus());
    background.send(1, Priority::NORMAL, &long).await.unwrap();
    // its first frame is on the bus, most of the others wait
    watch.recv().await;
    alarms.send(1, Priority::URGENT, &[7]).await.unwrap();
    alarms.send(2, Priority::URGENT, &[8]).await.unwrap();
    alarms.send(ALL, Priority::URGENT, &[9]).await.unwrap();

    let mut got = Vec::new();
    for _ in 0..3 {
        rx.wait_message().await.unwrap();
        let (_, _, message) = rx.message().unwrap();
        got.push(message.to_vec());
        rx.consume();
    }
    assert_eq!(got, [vec![7], vec![9], long]);
    // node 2's message passed too, a gap in the counts of the urgent class only: the split one is whole
    let stats = CanStats {
        gaps: 1,
        not_for_us: 1,
        ..CanStats::default()
    };
    assert_eq!(rx.source_mut().stats(), stats);
}

#[tokio::test(start_paused = true)]
async fn an_urgent_message_overtakes_a_split_one_on_classic_can() {
    let sim = BusConfig::classic(BitRate::M1);
    an_urgent_message_overtakes_a_split_one::<CanFraming, 3>(sim, CanFormat::Classic).await;
}

#[tokio::test(start_paused = true)]
async fn an_urgent_message_overtakes_a_split_one_on_can_fd() {
    let sim = BusConfig::fd(BitRate::M1, BitRate::M5);
    let format = CanFormat::Fd { rate_switch: true };
    an_urgent_message_overtakes_a_split_one::<CanFdFraming, 3>(sim, format).await;
}

/// A small node has one slot for all classes: the urgent messages are read past the split one in it.
#[tokio::test(start_paused = true)]
async fn an_urgent_message_overtakes_a_split_one_in_the_only_slot_on_classic_can() {
    let sim = BusConfig::classic(BitRate::M1);
    an_urgent_message_overtakes_a_split_one::<CanFraming, 1>(sim, CanFormat::Classic).await;
}

#[tokio::test(start_paused = true)]
async fn an_urgent_message_overtakes_a_split_one_in_the_only_slot_on_can_fd() {
    let sim = BusConfig::fd(BitRate::M1, BitRate::M5);
    let format = CanFormat::Fd { rate_switch: true };
    an_urgent_message_overtakes_a_split_one::<CanFdFraming, 1>(sim, format).await;
}
