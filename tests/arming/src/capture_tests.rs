//! A device that the ww hub records while a program arms a level: the recording has the calls, never the program's id.

use crate::client_tests::{Recording, motor_call};
use crate::hub_tests::{Bench, hub};
use std::sync::{Arc, Mutex};
use wire_weaver::shrink_wrap::MaxLen;
use wire_weaver_client::tap::TapSource;
use ww_arming::{End, calls};
use ww_hub::{CaptureHost, HostCapture, HostWatch, SavePath, Saved};
use ww_hub_api::{CaptureOptions, CaptureStats, LinkIds, Pressure, RecordWhat};
use ww_si::{Bytes, Fixed};
use ww_tap::ClientMap;

/// Keeps the messages of the device's links in memory.
#[derive(Clone, Default)]
struct Messages(Recording);

impl CaptureHost for Messages {
    fn start(&self, _: &str, _: &CaptureOptions) -> Result<Arc<dyn HostCapture>, String> {
        Ok(Arc::new(self.clone()))
    }
}

impl HostCapture for Messages {
    fn source(&self) -> TapSource {
        let messages = self.0.clone();
        TapSource::new(move || Box::new(messages.clone()))
    }

    fn set_options(&self, _: &CaptureOptions) {}

    fn client_map(&self, _: ClientMap) {}

    fn save(&self, _: &SavePath) -> Result<Saved, String> {
        Err("kept in memory only".into())
    }

    fn watch(&self, _: Pressure) -> Result<Box<dyn HostWatch>, String> {
        Err("read from memory only".into())
    }

    fn stats(&self) -> CaptureStats {
        CaptureStats {
            links: 1,
            records: Fixed::new(0),
            bytes: Bytes::new(0),
            ram: Bytes::new(0),
            dropped_producer: Fixed::new(0),
            dropped_ram: Fixed::new(0),
        }
    }

    fn end(&self) {}

    fn tap_lost(&self, _: &str) {}

    fn discard(&self) {}
}

#[tokio::test]
async fn a_capture_of_the_hub_has_no_id() {
    let recorded = Messages::default();
    let sent = Arc::new(Mutex::new(vec![]));
    let mut bench = Bench::start_recorded("capture", Arc::new(recorded.clone()), sent.clone());
    let program = bench.program("bench").await;
    let options = CaptureOptions {
        record: RecordWhat {
            frames: false,
            messages: true,
        },
        links: LinkIds::ByPeer,
        ram_max: None,
    };
    let captures = hub(bench.socket()).await;
    let key = MaxLen::new(bench.key.clone()).unwrap();
    let started = captures.captures().start(key, options).call().await;
    started.expect("the hub records");

    let armed = program.motor().arm("bench").send().await.expect("armed");
    assert_eq!(bench.call().await, "arm");
    bench.ping(&armed).await;
    armed.disarm(End::Closed).send().await.expect("armed still");

    let id: [u8; 8] = {
        let sent = sent.lock().unwrap();
        let arm = sent
            .iter()
            .find_map(|m: &Vec<u8>| motor_call(m, calls::ARM));
        *arm.expect("armed").first_chunk().expect("an id in front")
    };
    assert_ne!(id, [0; 8]);
    let recorded = recorded.0.messages();
    assert!(!recorded.iter().any(|m| m.windows(8).any(|at| at == id)));
    for item in [calls::ARM, calls::PING, calls::DISARM] {
        let args = recorded.iter().find_map(|m| motor_call(m, item));
        let args = args.unwrap_or_else(|| panic!("call {item} is recorded"));
        assert!(args.starts_with(&[0; 8]), "{args:?}");
    }
    bench.stop().await;
}
