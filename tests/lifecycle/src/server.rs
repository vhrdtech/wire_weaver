//! A server of `lifecycle_api` with holds. Its [Levels] are written out here, as the declarations say them.

use lifecycle_api::Voltage;
use tests_common::TestProcessEventsAsync;
use wire_weaver::lifecycle::{CheckError, Event, Instant, Levels, Place, SafeValue, Step};
use wire_weaver::lifecycle::{HoldRule, Level};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UNib32;
use ww_client_server::ResourceIndex;
use ww_device::lifecycle::{HoldTable, Holds};
use ww_si::{Fixed, Millis};

/// Outputs of the supply that can be held.
pub const OUTPUTS: u8 = 2;

/// Places of [LEVELS].
pub const PLACES: usize = 1 + OUTPUTS as usize;

const fn place(number: u8) -> Place {
    Place::new(number).expect("fewer places than a gate has bits")
}

const LEVELS: &[Level] = &[
    Level {
        path: &[Some(0)],
        first: place(0),
        elements: Fixed::new(1),
        hold: Some(HoldRule {
            required: true,
            keep_going: false,
            time: Millis::new(500),
            time_max: Millis::new(1000),
        }),
        limit: Some(Millis::new(800)),
    },
    Level {
        path: &[Some(1), None],
        first: place(1),
        elements: Fixed::new(OUTPUTS),
        hold: Some(HoldRule {
            required: false,
            keep_going: true,
            time: Millis::new(2000),
            time_max: Millis::new(2000),
        }),
        limit: None,
    },
];

pub struct Server {
    pub holds: Option<&'static dyn HoldTable>,
    motor_enabled: bool,
    supply_voltage: [Voltage; OUTPUTS as usize],
    led_on: bool,
}

impl Server {
    /// A device with holds, a new table for each.
    pub fn with_holds() -> Self {
        Server {
            holds: Some(Box::leak(Box::new(Holds::<PLACES>::new()))),
            ..Self::without_holds()
        }
    }

    pub fn without_holds() -> Self {
        Server {
            holds: None,
            motor_enabled: false,
            supply_voltage: [Voltage::bounded(0); OUTPUTS as usize],
            led_on: false,
        }
    }

    fn valid_indices_root_supply(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..OUTPUTS.into())
    }

    async fn changed_motor_enabled(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

    async fn changed_supply_voltage(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _index_chain: [ResourceIndex; 1],
    ) {
    }

    async fn changed_led_on(&mut self, _cx: &mut Context<'_, impl EventOut>) {}
}

impl Levels for Server {
    fn levels(&self) -> &'static [Level] {
        LEVELS
    }

    fn forget(&mut self, _place: Place) {}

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

pub mod api_impl {
    wire_weaver::ww_codegen!(
        lifecycle_api :: Bench for super::Server,
        server = true, no_alloc = false, use_async = true,
        property_model = "_=value_on_changed",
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
        self.holds
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}
