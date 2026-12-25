//! `hold_pytest_device PATH`: serves a device with holds (SRV-118) on the local socket at PATH until it is killed, and
//! says `listening` once a program can connect. One program at a time, as `tests_common` serves it.

use std::io::Write;
use tests_common::TestProcessEventsAsync;
use wire_weaver::lifecycle::{Gate, Levels};
use wire_weaver::prelude::*;
use ww_device::lifecycle::{HoldTable, Holds};

// spirit-level: allow(static-interior-mutability) the one device of this process, as firmware keeps its holds
static HOLDS: Holds<{ api_impl::PLACES }> = Holds::new();

#[derive(Default)]
struct Server {
    motor_enabled: bool,
    output_on: bool,
}

impl Server {
    fn lifecycle_gate(&self) -> &Gate {
        HOLDS.gate()
    }

    async fn changed_motor_enabled(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

    async fn changed_output_on(&mut self, _cx: &mut Context<'_, impl EventOut>) {}
}

mod api_impl {
    wire_weaver::ww_codegen!(
        hold_pytest_device_api :: Bench for super::Server,
        server = true, no_alloc = false, use_async = true,
        property_model = "_=value_on_changed",
        introspect = "with_docs",
    );
}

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

    fn holds(&self) -> Option<&'static dyn HoldTable> {
        Some(&HOLDS)
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

fn main() -> std::io::Result<()> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or_else(|| std::io::Error::other("usage: hold_pytest_device PATH"))?;
    let _device = tests_common::start_device_async_ipc(
        path.as_ref(),
        Server::default(),
        hold_pytest_device_api::BENCH_FULL_GID,
        hold_pytest_device_api::BENCH_WIRE_VERSION,
        tests_common::api!(api_impl),
    );
    let mut out = std::io::stdout();
    writeln!(out, "listening")?;
    out.flush()?;
    loop {
        std::thread::park();
    }
}
