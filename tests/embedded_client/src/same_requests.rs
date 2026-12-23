//! The requests of the client of firmware are those of the PC client, byte for byte.

use std::sync::{Arc, Mutex};

use embedded_client_api::{
    BLOCK_LEN_MAX, BOARD_FULL_GID, BOARD_WIRE_VERSION, Brightness, InputId, Voltage,
};
use tests_common::locked::Locked;
use wire_weaver::prelude::*;
use wire_weaver_client::{ClientConfig, Commander, WwClient};
use ww_si::{Bytes, Millis};

use crate::board::{Board, Memory, api_impl, connect, world};

pub struct PcClient {
    cmd: Commander,
}

impl WwClient for PcClient {
    fn default_config() -> ClientConfig {
        ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

mod pc {
    wire_weaver::ww_codegen!(
        embedded_client_api :: Board for super::PcClient,
        client = "std_client",
    );
}

/// The requests of the client of firmware.
fn embedded_requests(block: &[u8]) -> Vec<Vec<u8>> {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);
    main.ping().blocking_call().unwrap();
    let name = MaxLen::new("board").unwrap();
    main.greet(name).blocking_call().unwrap();
    main.measure(InputId(0)).blocking_call().unwrap();
    main.calibrate().blocking_call().unwrap_err();
    let data = MaxLen::new(RefVec::new_bytes(block)).unwrap();
    main.store(Bytes::new(70_000), data)
        .blocking_call()
        .unwrap();
    main.load().blocking_call().unwrap();
    main.read_label().blocking_call().unwrap();
    let label = MaxLen::new("pump").unwrap();
    main.write_label(label).blocking_call().unwrap();
    main.write_limit(Voltage::new(4000))
        .blocking_call()
        .unwrap();
    main.write_brightness(Brightness::bounded(3))
        .blocking_call()
        .unwrap();
    main.write_ramp(Millis::new(5)).blocking_call().unwrap();
    main.commit_staged().blocking_call().unwrap();
    main.channel(1).read_output().blocking_call().unwrap();
    main.channel(1)
        .write_output(Voltage::new(9))
        .blocking_call()
        .unwrap();
    main.channel(0)
        .alarm()
        .arm(Voltage::new(12))
        .blocking_call()
        .unwrap();
    main.channel_valid_indices().blocking_call().unwrap();
    main.self_test().blocking_call().unwrap();
    std::mem::take(&mut world.device().requests)
}

/// The same calls of the PC client.
async fn pc_requests(block: &[u8]) -> Vec<Vec<u8>> {
    let device = tests_common::start_device(
        "embedded_client/same_requests",
        Board::new(),
        BOARD_FULL_GID,
        BOARD_WIRE_VERSION,
        tests_common::api!(api_impl),
    );
    let main = PcClient::config(|c| {
        c.in_process_path(device.path())
            .resolver(tests_common::resolver())
    })
    .connect()
    .await
    .unwrap();
    let requests = Arc::new(Mutex::new(vec![]));
    let seen = requests.clone();
    device.filter_requests(move |request| {
        seen.locked().push(request.to_vec());
        false
    });
    main.ping().call().await.unwrap();
    let name = MaxLen::new("board".to_string()).unwrap();
    main.greet(name).call().await.unwrap();
    main.measure(InputId(0)).call().await.unwrap();
    main.calibrate().call().await.unwrap_err();
    let data = MaxLen::new(block.to_vec()).unwrap();
    main.store(Bytes::new(70_000), data).call().await.unwrap();
    main.load().call().await.unwrap();
    main.read_label().read().await.unwrap();
    let label = MaxLen::new("pump".to_string()).unwrap();
    main.write_label(label).write().await.unwrap();
    main.write_limit(Voltage::new(4000)).write().await.unwrap();
    main.write_brightness(Brightness::bounded(3))
        .write()
        .await
        .unwrap();
    main.write_ramp(Millis::new(5)).write().await.unwrap();
    main.commit_staged().commit().await.unwrap();
    main.channel(1).read_output().read().await.unwrap();
    main.channel(1)
        .write_output(Voltage::new(9))
        .write()
        .await
        .unwrap();
    main.channel(0)
        .alarm()
        .arm(Voltage::new(12))
        .call()
        .await
        .unwrap();
    main.channel_valid_indices().read().await.unwrap();
    main.self_test().call().await.unwrap();
    std::mem::take(&mut requests.locked())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_same_calls_send_the_same_bytes_as_on_a_pc() {
    let block: Vec<u8> = (0..BLOCK_LEN_MAX).map(|i| (i * 7) as u8).collect();
    let pc = pc_requests(&block).await;
    let embedded = embedded_requests(&block);
    assert_eq!(embedded.len(), 17, "one request per call");
    assert_eq!(embedded, pc);
}
