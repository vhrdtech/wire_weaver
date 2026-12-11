//! A server of `flash_budget_api::RefuseTyped`: its call is refused with `InUse` and a typed detail (API-80), see
//! `src/detail_budget.rs`.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[macro_use]
#[path = "../flash_budget.rs"]
mod flash_budget;
#[path = "../detail_budget.rs"]
mod detail_budget;

use wire_weaver::prelude::*;

flash_budget_server_impl!(RefuseTyped);

impl ServerState {
    #[inline(never)]
    fn locked(
        &mut self,
        _cx: &mut Context<'_, impl Out>,
    ) -> RpcResult<Result<(), CommonError<'_, flash_budget_api::Holder>>> {
        flash_budget::black_box(RpcResult::Ready(Err(CommonError::InUse {
            by: Detail::Typed(flash_budget_api::Holder::Leds),
        })))
    }
}

detail_budget::detail_main!();
