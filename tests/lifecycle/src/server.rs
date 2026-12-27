//! A server of `lifecycle_api::Bench` with holds, its levels generated.

use crate::generated_server::Ramp;
use lifecycle_api::Voltage;
use tests_common::TestProcessEventsAsync;
use wire_weaver::lifecycle::{Gate, Levels, Lifecycle};
use wire_weaver::prelude::*;
use ww_client_server::ResourceIndex;
use ww_device::lifecycle::{HoldTable, Holds, SmallHolds};

/// Outputs of the supply, as many as can be held.
pub const OUTPUTS: u8 = 2;

/// The gate of a device without holds: nothing is ever held.
static NO_HOLDS: Gate = Gate::new();

pub struct Server {
    pub holds: Option<&'static dyn HoldTable>,
    gate: &'static Gate,
    ramp: Ramp,
    motor_enabled: bool,
    supply_voltage: [Voltage; OUTPUTS as usize],
    led_on: bool,
}

impl Server {
    /// A device with holds, a new table for each.
    pub fn with_holds() -> Self {
        Self::with_table(Box::leak(Box::new(Holds::<{ api_impl::PLACES }>::new())))
    }

    /// A device whose table leaves out what it can, one per process.
    pub fn with_small_holds() -> Self {
        // --8<-- [start:small]
        static HOLDS: SmallHolds<{ api_impl::PLACES }> = SmallHolds::new();
        // --8<-- [end:small]
        Self::with_table(&HOLDS)
    }

    fn with_table(holds: &'static dyn HoldTable) -> Self {
        Server {
            holds: Some(holds),
            gate: holds.gate(),
            ..Self::without_holds()
        }
    }

    pub fn without_holds() -> Self {
        Server {
            holds: None,
            gate: &NO_HOLDS,
            ramp: Ramp::default(),
            motor_enabled: false,
            supply_voltage: [Voltage::bounded(0); OUTPUTS as usize],
            led_on: false,
        }
    }

    fn lifecycle_gate(&self) -> &Gate {
        self.gate
    }

    fn motor_lifecycle(&mut self) -> &mut impl Lifecycle {
        &mut self.ramp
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

pub mod api_impl {
    wire_weaver::ww_codegen!(
        lifecycle_api :: Bench for super::Server,
        server = true, no_alloc = false, use_async = true,
        property_model = "_=value_on_changed",
        hold_elements = 2,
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
