//! Flash and static memory of a server behind its link whose levels can be held (SRV-118), over the same server without
//! a declaration: `fw_budget --holds`. Built only, never run: the packet and the clock are opaque, so nothing of the
//! server is dropped.
#![no_main]
#![no_std]

#[path = "../quiet_panic.rs"]
mod quiet_panic;

#[cfg(feature = "holds-async")]
#[path = "../holds_async.rs"]
mod server;
#[cfg(not(feature = "holds-async"))]
#[path = "../holds_blocking.rs"]
mod server;

use core::hint::black_box;
use cortex_m_rt::entry;
#[cfg(not(feature = "holds-async"))]
use wire_weaver::prelude::BlockingEventOut as Out;
#[cfg(feature = "holds-async")]
use wire_weaver::prelude::EventOut as Out;
use wire_weaver::prelude::*;
use ww_device::LinkConfig;

const MESSAGE_LEN_MAX: usize = 128;

/// The outputs; the pins are opaque.
struct Board {
    #[cfg(feature = "holds-declared")]
    holds: &'static dyn ww_device::lifecycle::HoldTable,
}

macro_rules! outputs {
    ($($get:ident $set:ident),*) => {
        impl Board {
            $(
                #[inline(never)]
                fn $set(
                    &mut self,
                    _cx: &mut Context<'_, impl Out>,
                    value: bool,
                ) -> SetResult<CommonError<'_>> {
                    black_box(value);
                    Set
                }

                #[inline(never)]
                fn $get(
                    &mut self,
                    _cx: &mut Context<'_, impl Out>,
                ) -> GetResult<bool, CommonError<'_>> {
                    Value(black_box(false))
                }
            )*
        }
    };
}

outputs!(get_o0_on set_o0_on);
#[cfg(feature = "holds-five")]
outputs!(get_o1_on set_o1_on, get_o2_on set_o2_on, get_o3_on set_o3_on, get_o4_on set_o4_on);

#[cfg(not(feature = "holds-async"))]
macro_rules! server {
    ($root:ident) => {
        wire_weaver::ww_codegen!(
            flash_budget_api :: $root for super::Board,
            server = true, no_alloc = true, use_async = false,
            property_model = "_=get_set",
            introspect = "no_docs",
        );
    };
}

#[cfg(feature = "holds-async")]
macro_rules! server {
    ($root:ident) => {
        wire_weaver::ww_codegen!(
            flash_budget_api :: $root for super::Board,
            server = true, no_alloc = true, use_async = true,
            handler_model = "_=sync",
            property_model = "_=get_set",
            introspect = "no_docs",
        );
    };
}

mod api_impl {
    #[cfg(all(feature = "holds-declared", feature = "holds-five"))]
    server!(Held5);
    #[cfg(all(feature = "holds-declared", not(feature = "holds-five")))]
    server!(Held1);
    #[cfg(all(not(feature = "holds-declared"), feature = "holds-five"))]
    server!(Outputs5);
    #[cfg(all(not(feature = "holds-declared"), not(feature = "holds-five")))]
    server!(Outputs1);
}

#[cfg(feature = "holds-declared")]
impl Board {
    fn lifecycle_gate(&self) -> &wire_weaver::lifecycle::Gate {
        self.holds.gate()
    }
}

fn config() -> LinkConfig<'static> {
    LinkConfig::new(
        flash_budget_api::FLOOR_FULL_GID,
        flash_budget_api::FLOOR_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    )
}

#[entry]
fn main() -> ! {
    server::run()
}
