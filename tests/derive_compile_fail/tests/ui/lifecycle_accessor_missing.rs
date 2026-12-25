// the motor has `steps`: the server must hand out their driver with `motor_lifecycle` (SRV-118)
use lifecycle_api::Voltage;
use wire_weaver::lifecycle::Gate;
use wire_weaver::prelude::*;
use ww_client_server::ResourceIndex;

static GATE: Gate = Gate::new();

pub struct Server {
    motor_enabled: bool,
    supply_voltage: [Voltage; 2],
    led_on: bool,
}

impl Server {
    fn lifecycle_gate(&self) -> &Gate {
        &GATE
    }

    fn valid_indices_root_supply(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..2)
    }

    fn changed_motor_enabled(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {}

    fn changed_supply_voltage(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) {
    }

    fn changed_led_on(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {}
}

mod api_impl {
    wire_weaver::ww_codegen!(
        lifecycle_api :: Bench for super::Server,
        server = true, no_alloc = true, use_async = false,
        property_model = "_=value_on_changed",
    );
}

fn main() {}
