//! `arming_pytest_device PATH`: serves a device whose levels are armed (SRV-122) on the local socket at PATH until it is
//! killed, and says `listening` once a program can connect. One program at a time, as `tests_common` serves it.

use std::io::Write;
use tests_common::{ARM_PLACES, TestProcessEventsAsync};
use wire_weaver::lifecycle::{Gate, Levels};
use wire_weaver::prelude::*;
use ww_device::arming::Arms;

// the one device of this process, as firmware keeps its table
static ARMS: Arms<ARM_PLACES> = Arms::new(&api_impl::ARMING);

struct Server {
    motor_enabled: bool,
    output_on: bool,
    observe: api_impl::ObserveState,
}

impl Server {
    fn lifecycle_gate(&self) -> &Gate {
        ARMS.gate()
    }

    /// The generated server reads the property `state` here.
    fn arming(&self) -> &'static Arms<ARM_PLACES> {
        &ARMS
    }

    fn observe_state(&mut self) -> &mut api_impl::ObserveState {
        &mut self.observe
    }

    fn set_motor_enabled(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: bool,
    ) -> SetResult<CommonError<'_>> {
        self.motor_enabled = value;
        Set
    }

    fn get_motor_enabled(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        Value(self.motor_enabled)
    }

    fn set_output_on(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: bool,
    ) -> SetResult<CommonError<'_>> {
        self.output_on = value;
        Set
    }

    fn get_output_on(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        Value(self.output_on)
    }
}

// --8<-- [start:not_observed]
mod api_impl {
    wire_weaver::ww_codegen!(
        python_arming_api :: Bench for super::Server,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        property_model = "_=get_set",
        // who watches the output is only read here (SRV-132)
        not_observed = ["output.arming"],
        introspect = "with_docs",
    );
}
// --8<-- [end:not_observed]

impl TestProcessEventsAsync for Server {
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
        let mut buf = [0; 128];
        let sent = self.poll_properties(out, (), now_ms * 1000, &mut buf).await;
        sent.expect("room for an update");
    }

    fn arms(&self) -> Option<&'static Arms<ARM_PLACES>> {
        Some(&ARMS)
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

fn main() -> std::io::Result<()> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or_else(|| std::io::Error::other("usage: arming_pytest_device PATH"))?;
    let server = Server {
        motor_enabled: false,
        output_on: false,
        observe: api_impl::ObserveState::new(Default::default()),
    };
    let _device = tests_common::start_device_async_ipc(
        path.as_ref(),
        server,
        python_arming_api::BENCH_FULL_GID,
        python_arming_api::BENCH_WIRE_VERSION,
        tests_common::api!(api_impl),
    );
    let mut out = std::io::stdout();
    writeln!(out, "listening")?;
    out.flush()?;
    loop {
        std::thread::park();
    }
}
