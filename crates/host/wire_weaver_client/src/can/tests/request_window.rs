//! A device whose controller holds 3 received frames while it sends its replies: the host keeps its requests to what
//! fits (TR-37).

use wire_weaver::Priority;

use super::device_order::{answered, attach_host_in};
use super::*;

/// What the controller holds, less one for a ping.
const RX_FRAMES: u8 = 2;

/// Requests of one frame, each answered with 300 bytes.
fn many() -> Vec<(Priority, u8)> {
    (0..16).map(|id| (Priority::NORMAL, id)).collect()
}

async fn a_slow_node_loses_nothing<F: CanForm + 'static>(name: &'static str, sim: BusConfig) {
    let bus = Bus::new(sim);
    let node = bus.attach(NodeConfig::default());
    let config = ww_device::LinkConfig {
        rx_frames: RX_FRAMES,
        ..link_config()
    };
    let (_events_rx, _dev) = start_device_with::<F>(node.clone(), node_id(1), config);
    let host = attach_host_in::<F>(name, &bus);
    let (cmd_tx, _host_loop) = start_host(&host, node_id(1));
    connect(&cmd_tx, (0, 3)).await.result.unwrap();

    assert_eq!(
        answered(&cmd_tx, &many()).await,
        (0..16).collect::<Vec<_>>()
    );

    // a long request between short ones goes alone
    let timeout = Duration::from_secs(1);
    let long = [0x40; 200];
    let requests = many();
    let (order, reply) = tokio::join!(
        answered(&cmd_tx, &requests),
        request(&cmd_tx, &long, timeout)
    );
    assert_eq!(order, (0..16).collect::<Vec<_>>());
    assert_eq!(reply.unwrap()[..200], long);

    // an urgent request made last waits for the few in flight only
    let mut requests = many();
    requests.push((Priority::URGENT, 99));
    let order = answered(&cmd_tx, &requests).await;
    let turn = order.iter().position(|id| *id == 99).unwrap();
    assert!(turn <= usize::from(RX_FRAMES), "{order:?}");

    assert_eq!(node.stats().rx_lost, 0);
    assert_eq!(host.stats(), CanStats::default(), "nothing dropped");
}

#[tokio::test(start_paused = true)]
async fn a_slow_node_loses_nothing_on_classic_can() {
    let sim = BusConfig::classic(BitRate::M1);
    let test = a_slow_node_loses_nothing::<CanFraming>("slow", sim);
    tokio::task::LocalSet::new().run_until(test).await;
}

#[tokio::test(start_paused = true)]
async fn a_slow_node_loses_nothing_on_can_fd() {
    let sim = BusConfig::fd(BitRate::M1, BitRate::M5);
    let test = a_slow_node_loses_nothing::<CanFdFraming>("slow-fd", sim);
    tokio::task::LocalSet::new().run_until(test).await;
}

/// The same node without a limit in its device info: what the limit is for.
#[tokio::test(start_paused = true)]
async fn a_slow_node_without_a_limit_loses_requests() {
    let test = async {
        let bus = Bus::new(BusConfig::classic(BitRate::M1));
        let node = bus.attach(NodeConfig::default());
        let (_events_rx, _dev) = start_device(node.clone(), node_id(1));
        let (host, _) = attach_host("overrun", &bus);
        let (cmd_tx, _host_loop) = start_host(&host, node_id(1));
        connect(&cmd_tx, (0, 3)).await.result.unwrap();
        let mut replies = vec![];
        for (_, id) in many() {
            let cmd_tx = cmd_tx.clone();
            replies.push(tokio::spawn(async move {
                request(&cmd_tx, &[0x40, id], Duration::from_secs(1)).await
            }));
        }
        let mut lost = 0;
        for reply in replies {
            lost += u32::from(reply.await.unwrap().is_err());
        }
        assert!(lost > 0);
        assert!(node.stats().rx_lost > 0);
    };
    tokio::task::LocalSet::new().run_until(test).await;
}
