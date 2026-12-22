//! A CAN bus of the hub whose adapter is a device of the same hub (CBUS-22), as a `ww_can` board can be.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use wire_weaver_client::can::{CanBus, CanBusConfig, CanFrame, CanInterface};

use super::{Client, start};

/// An interface that puts its adapter back over a connection through the hub.
struct ThroughHub {
    adapter: Client,
    /// What the adapter answered to the close
    put_back: Arc<Mutex<Option<Result<u32, String>>>>,
}

impl CanInterface for ThroughHub {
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
        let answer = self.adapter.add(2, 3).call().await;
        *self.put_back.lock().unwrap() = Some(answer.map_err(|e| e.to_string()));
        Ok(())
    }
}

/// The hub closes its buses while their adapters still answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_adapter_is_put_back_before_the_hub_lets_it_go() {
    let bench = start("can_adapter", Duration::from_secs(30));
    let put_back = Arc::default();
    let interface = ThroughHub {
        adapter: bench.client().await,
        put_back: Arc::clone(&put_back),
    };
    let _bus = CanBus::attach("hub-adapter", interface, CanBusConfig::new()).unwrap();
    bench.stop().await;
    assert_eq!(*put_back.lock().unwrap(), Some(Ok(5)));
}
