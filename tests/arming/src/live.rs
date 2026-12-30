//! A machine behind the real event loop of the client library, for tests of programs that arm its levels: straight on
//! the simulated link here, behind a ww hub in [hub_tests](crate::hub_tests).

use crate::machine::{AsyncMachine, Machine as _, MachineArms, async_impl};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tests_common::{ARM_PLACES, Fate, TestDevice, TestProcessEventsAsync};
use wire_weaver::lifecycle::{ArmTable, Levels};
use wire_weaver::prelude::*;
use wire_weaver_client::{ClientConfig, Commander, Error, WwClient};
use ww_client_server::terms::Millis;
use ww_client_server::util::ser_stream_sideband_event;
use ww_client_server::{Request, RequestKind, StreamSideband};
use ww_device::arming::Arms;

/// A program with the generated client of the machine.
pub struct Client {
    pub cmd: Commander,
}

impl WwClient for Client {
    fn default_config() -> ClientConfig {
        ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, Error> {
        Ok(Self { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        arming_api :: Machine for super::Client,
        client = "std_client",
    );
}

impl Client {
    pub async fn connect(device: &TestDevice) -> Self {
        let config = |_| {
            ClientConfig::new()
                .in_process_path(device.path())
                .resolver(tests_common::resolver())
        };
        Client::config(config).connect().await.expect("connect")
    }
}

impl TestProcessEventsAsync for AsyncMachine {
    type Medium = ();

    async fn process_request_from<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl EventOut,
        medium: (),
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, bytes, scratch, out, medium)
            .await
    }

    async fn poll(&mut self, out: &mut impl EventOut, now_ms: u64) {
        self.poll_observed(out, now_ms * 1000).await;
    }

    fn arms(&self) -> Option<&'static Arms<ARM_PLACES>> {
        Some(self.arms_table())
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

/// A machine built without introspection.
pub struct Undescribed(pub AsyncMachine);

impl TestProcessEventsAsync for Undescribed {
    type Medium = ();

    async fn process_request_from<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl EventOut,
        medium: (),
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let request = Request::from_ww_bytes(bytes)?;
        if matches!(request.kind, RequestKind::Introspect) {
            // as its generated code does: the end, and no data before it
            return ser_stream_sideband_event(scratch, request.seq.0, &[], StreamSideband::Close);
        }
        self.0
            .process_request_from(origin, bytes, scratch, out, medium)
            .await
    }

    async fn poll(&mut self, out: &mut impl EventOut, now_ms: u64) {
        self.0.poll(out, now_ms).await;
    }

    fn arms(&self) -> Option<&'static Arms<ARM_PLACES>> {
        self.0.arms()
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        TestProcessEventsAsync::levels(&mut self.0)
    }
}

/// A machine at rest with a table of its own.
pub fn machine() -> AsyncMachine {
    let arms: &'static MachineArms = Box::leak(Box::new(Arms::new(AsyncMachine::TABLE)));
    AsyncMachine::new(arms)
}

/// How long the device of [start_for_hub] waits for a ping: longer than any test runs.
pub const PATIENCE: Millis<u32> = Millis::new(600_000);

/// A machine at rest that waits [PATIENCE] for a ping of a program that asks for no time.
pub fn patient_machine() -> AsyncMachine {
    let mut levels = AsyncMachine::TABLE.levels.to_vec();
    for rule in levels.iter_mut().filter_map(|level| level.hold.as_mut()) {
        (rule.time, rule.time_max) = (PATIENCE, PATIENCE);
    }
    let table = ArmTable {
        levels: levels.leak(),
        ..*AsyncMachine::TABLE
    };
    let arms: &'static MachineArms = Box::leak(Box::new(Arms::new(Box::leak(Box::new(table)))));
    AsyncMachine::new(arms)
}

/// Behind a hub, which finds it as `inproc:PATH`. It serves real time, so it is patient. The hub knows no more of its
/// API than programs say.
pub fn start_for_hub(path: &str) -> TestDevice {
    start_machine(path, Undescribed(patient_machine()))
}

/// As [start_for_hub], a machine that tells the hub its API.
pub fn start_described(path: &str) -> TestDevice {
    start_machine(path, patient_machine())
}

fn start_machine(
    path: &str,
    machine: impl TestProcessEventsAsync<Medium = ()> + Send + 'static,
) -> TestDevice {
    tests_common::start_device_async(
        path,
        machine,
        arming_api::MACHINE_FULL_GID,
        arming_api::MACHINE_WIRE_VERSION,
        tests_common::api!(async_impl),
    )
}

/// On the runtime of the test, whose clock may be a paused one, and what cuts it off from its host. Call it in
/// [local].
pub fn start(path: &str) -> (TestDevice, Arc<AtomicBool>) {
    let is_cut = Arc::new(AtomicBool::new(false));
    let cut = is_cut.clone();
    let device = tests_common::start_device_async_udp(
        path,
        machine(),
        arming_api::MACHINE_FULL_GID,
        arming_api::MACHINE_WIRE_VERSION,
        tests_common::api!(async_impl),
        Box::new(move |_| match cut.load(Ordering::Relaxed) {
            true => Fate::Drop,
            false => Fate::Deliver,
        }),
    );
    (device, is_cut)
}

/// Runs a test on a `LocalSet`, where the device's task is.
pub async fn local(test: impl Future<Output = ()>) {
    tokio::task::LocalSet::new().run_until(test).await;
}
