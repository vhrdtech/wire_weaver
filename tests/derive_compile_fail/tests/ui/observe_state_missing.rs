// the API observes `ticks`: the server needs `observe_state()`, or `not_observed` in its call (SRV-132)
use wire_weaver::prelude::*;
use ww_si::Fixed;
use ww_si::prefix::One;
use ww_si::units::Item;

pub struct Server {
    ticks: Fixed<Item, One, u32>,
    status: u8,
    load: Fixed<Item, One, u16>,
    bus_state: u8,
    bus_errors: Fixed<Item, One, u32>,
}

impl Server {
    fn changed_status(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {}
}

mod api_impl {
    wire_weaver::ww_codegen!(
        observe_gained_api :: some :: Bench for super::Server,
        server = true, no_alloc = true, use_async = false,
        property_model = "_=value_on_changed",
    );
}

fn main() {}
