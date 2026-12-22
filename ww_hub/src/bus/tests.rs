//! When a bus closes, with an interface that says so and takes its time.

use std::sync::atomic::{AtomicU32, Ordering};

use futures_util::FutureExt as _;
use tokio::sync::Semaphore;
use wire_weaver_client::can::{CanBusConfig, CanFrame, CanInterface, CanOpener};

use super::*;
use crate::HubConfig;

/// The bus name the opener here opens.
const BUS: &str = "ww-hub-slow";
/// The device key of a node on it.
const NODE: &str = "can:ww-hub-slow:5";
const PROGRAM: Asker = Asker(1);

/// How often the interface was opened, and began to close.
static OPENED: AtomicU32 = AtomicU32::new(0);
static CLOSING: AtomicU32 = AtomicU32::new(0);
/// A permit lets one close end.
static MAY_CLOSE: Semaphore = Semaphore::const_new(0);

struct SlowInterface;

impl CanInterface for SlowInterface {
    async fn send(&self, _: &CanFrame) -> std::io::Result<()> {
        Ok(())
    }

    async fn receive(&self) -> std::io::Result<CanFrame> {
        std::future::pending().await
    }

    fn take_rx_overflows(&self) -> u32 {
        0
    }

    fn is_fd(&self) -> bool {
        false
    }

    async fn close(&self) -> std::io::Result<()> {
        CLOSING.fetch_add(1, Ordering::Relaxed);
        MAY_CLOSE.acquire().await.expect("never closed").forget();
        Ok(())
    }
}

inventory::submit! {
    CanOpener::new(
        BUS,
        |name| Box::pin(async move {
            OPENED.fetch_add(1, Ordering::Relaxed);
            CanBus::attach(&name, SlowInterface, CanBusConfig::new())
        }),
        || Box::pin(async { Ok(vec![]) }),
    )
}

fn counts() -> (u32, u32) {
    (
        OPENED.load(Ordering::Relaxed),
        CLOSING.load(Ordering::Relaxed),
    )
}

fn hub() -> Arc<Hub> {
    let mut config = HubConfig::from_env().unwrap();
    config.linger = Duration::from_secs(30);
    Hub::new(&config, std::path::PathBuf::new())
}

/// The next event told already.
fn told(events: &mut wire_weaver_server::Subscription<EventOwned>) -> Option<EventOwned> {
    let event = std::future::poll_fn(|cx| events.poll_recv(cx)).now_or_never()?;
    event.expect("the hub is there").ok()
}

fn is_open(hub: &Hub) -> bool {
    hub.buses.find(BUS).is_some()
}

/// Lets the tasks that are ready run; the clock is paused.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// The registry hears of the close, and the next program opens the interface, only once it is let go.
#[tokio::test(start_paused = true)]
async fn a_bus_is_told_closed_once_its_interface_is_let_go() {
    let hub = hub();
    let mut events = hub.events.subscribe();
    let (program, _) = attach(&hub, PROGRAM, BUS).await.unwrap();
    assert!(matches!(told(&mut events), Some(EventOwned::Opened { .. })));
    drop(program);
    tokio::time::sleep(Duration::from_secs(29)).await;
    assert_eq!((is_open(&hub), counts()), (true, (1, 0)));
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!((is_open(&hub), counts()), (false, (1, 1)));
    assert!(told(&mut events).is_none(), "still closing");

    let next = tokio::spawn({
        let hub = hub.clone();
        async move {
            attach(&hub, Asker(2), BUS)
                .await
                .map(|(program, _)| program)
        }
    });
    settle().await;
    assert_eq!(counts(), (1, 1), "opened while it closes");
    MAY_CLOSE.add_permits(1);
    let _next = next.await.unwrap().unwrap();
    assert_eq!(counts(), (2, 1));
    assert!(matches!(told(&mut events), Some(EventOwned::Closed { .. })));
    assert!(matches!(told(&mut events), Some(EventOwned::Opened { .. })));
}

/// A node the hub has open keeps its bus; the linger counts from the last program, not again from the node.
#[tokio::test(start_paused = true)]
async fn a_bus_stays_for_its_open_nodes() {
    MAY_CLOSE.add_permits(1);
    let hub = hub();
    assert!(NodeHold::take(&hub, NODE).await.is_none(), "no such bus");
    let (program, _) = attach(&hub, PROGRAM, BUS).await.unwrap();
    let node = NodeHold::take(&hub, NODE).await.expect("the bus is open");
    drop(program);
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!((is_open(&hub), counts()), (true, (1, 0)));
    drop(node);
    settle().await;
    assert_eq!((is_open(&hub), counts()), (false, (1, 1)));
}

/// A node whose clock the hub steers doesn't keep the bus for the sync linger, as a USB device stays.
#[tokio::test]
async fn a_steered_node_goes_after_the_linger() {
    let hub = hub();
    let usb = "usb:c0de:cafe:1";
    for key in [NODE, usb] {
        hub.steering.locked().steer(key);
    }
    assert_eq!(hub.linger_for(NODE), Some(hub.linger));
    assert_ne!(hub.linger_for(usb), Some(hub.linger));
}
