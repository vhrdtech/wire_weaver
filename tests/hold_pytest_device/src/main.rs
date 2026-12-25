//! `hold_pytest_device PATH`: serves a device with holds (SRV-118) on the local socket at PATH until it is killed, and
//! says `listening` once a program can connect. One program at a time, as `tests_common` serves it.

use std::io::Write;
use tests_common::TestProcessEventsAsync;
use wire_weaver::lifecycle::{
    CheckError, Event, HoldRule, Instant, Level, Levels, Place, SafeValue, Step,
};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UNib32;
use ww_device::lifecycle::{HoldTable, Holds};
use ww_si::{Fixed, Millis};

/// Places of [LEVELS].
const PLACES: usize = 2;

// spirit-level: allow(static-interior-mutability) the one device of this process, as firmware keeps its holds
static HOLDS: Holds<PLACES> = Holds::new();

const fn level(path: &'static [Option<u32>], number: u8, required: bool) -> Level {
    Level {
        path,
        first: Place::new(number).expect("fewer places than a gate has bits"),
        elements: Fixed::new(1),
        hold: Some(HoldRule {
            required,
            keep_going: !required,
            time: Millis::new(3_600_000),
            time_max: Millis::new(3_600_000),
        }),
        limit: None,
    }
}

const LEVELS: &[Level] = &[level(&[Some(0)], 0, true), level(&[Some(1)], 1, false)];

#[derive(Default)]
struct Server {
    motor_enabled: bool,
    output_on: bool,
}

impl Server {
    async fn changed_motor_enabled(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

    async fn changed_output_on(&mut self, _cx: &mut Context<'_, impl EventOut>) {}
}

impl Levels for Server {
    fn levels(&self) -> &'static [Level] {
        LEVELS
    }

    fn step(&mut self, _place: Place, _event: Event, _now: Instant) -> Step {
        Step::Done
    }

    fn safe_value<'b>(
        &self,
        _place: Place,
        _event: Event,
        _index: usize,
        _path: &'b mut [UNib32],
        _value: &'b mut [u8],
    ) -> Result<Option<SafeValue<'b>>, ShrinkWrapError> {
        Ok(None)
    }

    fn check(&self, _path: &[UNib32], _value: &[u8]) -> Result<(), CheckError> {
        Err(CheckError::NotWritable)
    }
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
