//! The order of the host's messages on a simulated bus: an urgent message passes a split one in progress (TR-35).

use wire_weaver::Priority;
use ww_can_sim::{BitRate, Bus, BusConfig, Driver, NodeConfig};
use ww_device::can::CanSource;
use ww_device::transport::{FramedRx, MessageRx, RxFramer};
use ww_link::can::{CanSender, CanStats};
use ww_link::{CanFdFraming, CanForm, CanFraming};

use super::{SimInterface, node_id};
use crate::can::{CanBus, CanBusConfig, CanFormat};

/// The longest message of the node, and the length of the split one.
const SLOT: usize = 600;

/// A node with 3 priority classes, the fewest a receiver keeps, gets the urgent message first and both whole.
async fn an_urgent_message_overtakes_a_split_one<F: CanForm>(sim: BusConfig, format: CanFormat) {
    let bus = Bus::new(sim);
    // read only once both are sent
    let node = bus.attach(NodeConfig {
        rx_fifo_len: 256,
        ..NodeConfig::default()
    });
    let watch = bus.attach(NodeConfig::default());
    let interface = SimInterface::new(
        bus.attach(NodeConfig::default()),
        format != CanFormat::Classic,
    );
    let name = format!("overtake:{format:?}");
    let host = CanBus::attach(name, interface, CanBusConfig::new().format(format)).unwrap();
    let mut assembly = vec![0u8; 3 * SLOT + F::FRAME_LEN];
    let source = CanSource::<_, 64, 3, F>::new(Driver::new(node), node_id(1));
    let mut rx = FramedRx::<_, _, RxFramer<'_, F, CanSender, 3>>::with_slots(
        source,
        &mut assembly,
        SLOT,
    );

    let long: Vec<u8> = (0..SLOT).map(|n| n as u8).collect();
    let (mut background, mut alarms) = (host.chorus(), host.chorus());
    background.send(1, Priority::NORMAL, &long).await.unwrap();
    // its first frame is on the bus, most of the others wait
    watch.recv().await;
    alarms.send(1, Priority::URGENT, &[7]).await.unwrap();

    let mut got = Vec::new();
    for _ in 0..2 {
        rx.wait_message().await.unwrap();
        let (_, _, message) = rx.message().unwrap();
        got.push(message.to_vec());
        rx.consume();
    }
    assert_eq!(got, [vec![7], long]);
    assert_eq!(rx.source_mut().stats(), CanStats::default());
}

#[tokio::test(start_paused = true)]
async fn an_urgent_message_overtakes_a_split_one_on_classic_can() {
    let sim = BusConfig::classic(BitRate::M1);
    an_urgent_message_overtakes_a_split_one::<CanFraming>(sim, CanFormat::Classic).await;
}

#[tokio::test(start_paused = true)]
async fn an_urgent_message_overtakes_a_split_one_on_can_fd() {
    let sim = BusConfig::fd(BitRate::M1, BitRate::M5);
    let format = CanFormat::Fd { rate_switch: true };
    an_urgent_message_overtakes_a_split_one::<CanFdFraming>(sim, format).await;
}
