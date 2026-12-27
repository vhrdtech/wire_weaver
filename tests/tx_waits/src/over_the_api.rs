//! A client reads the waits and resets them.

use std::sync::{Arc, Mutex};

use wire_weaver::Priority;
use wire_weaver_client::{ClientConfig, Commander, WwClient};
use ww_device::Instant;

use crate::id_of;
use crate::node::{Node, Waits, api_impl};

struct Client {
    cmd: Commander,
}

impl WwClient for Client {
    fn default_config() -> ClientConfig {
        ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        tx_waits_api :: CanNode for super::Client,
        client = "std_client",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_reads_the_waits_and_resets_them() {
    let waits = Arc::new(Mutex::new(Waits::new()));
    let id = id_of(Priority::URGENT, 1, 0);
    {
        let mut waits = waits.lock().unwrap();
        let at = Instant::from_micros;
        let marker = waits.queued(id, None, at(100), at(110));
        assert_eq!(waits.started(marker, at(410)), None);
        waits.given_up(id);
    }
    let device = tests_common::start_device(
        "tx_waits",
        Node::new(waits),
        tx_waits_api::CAN_NODE_FULL_GID,
        tx_waits_api::CAN_NODE_WIRE_VERSION,
        tests_common::api!(api_impl),
    );
    let client = Client::config(|c| {
        c.in_process_path(device.path())
            .resolver(tests_common::resolver())
    })
    .connect()
    .await
    .expect("connect");

    let level = u32::from(Priority::URGENT.level());
    let read = client.tx_waits().read_waits(level).read().await.unwrap();
    assert_eq!(read.started.get().0, 1);
    assert_eq!(read.never_sent.get().0, 1);
    assert_eq!(read.events_lost.get().0, 0);
    let longest = read.longest.expect("one went out");
    assert_eq!(longest.id.to_raw(), id);
    assert_eq!(longest.before.get().0, 10);
    assert_eq!(longest.in_controller.get().0, 300);
    let bucket = read.in_controller[0];
    assert_eq!((bucket.from.get().0, bucket.frames.get().0), (256, 1));

    let other = client.tx_waits().read_waits(0).read().await.unwrap();
    assert_eq!(other.started.get().0, 0);
    assert_eq!(other.longest, None);
    assert!(client.tx_waits().read_waits(8).read().await.is_err());

    client.tx_waits().reset().call().await.unwrap();
    let read = client.tx_waits().read_waits(level).read().await.unwrap();
    assert_eq!(read.started.get().0, 0);
    assert!(read.in_controller.is_empty());
}
