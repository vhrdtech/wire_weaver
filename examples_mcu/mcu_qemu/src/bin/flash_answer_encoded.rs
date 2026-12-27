//! Flash budget (TEST-30): a server of `flash_budget_api::Capable` whose answer is from the bytes `build.rs` made (SRV-121).
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[macro_use]
#[path = "../flash_budget.rs"]
mod flash_budget;
mod answers {
    use flash_budget_api::Capabilities;
    include!(concat!(env!("OUT_DIR"), "/answers.rs"));
}

use flash_budget_api::Capabilities;
use wire_weaver::prelude::*;

flash_budget_server!(Capable);

impl ServerState {
    base_handlers!();

    #[inline(never)]
    fn capabilities(
        &mut self,
        _cx: &mut Context<'_, impl Out>,
    ) -> RpcResult<Encoded<Capabilities<'static>>> {
        flash_budget::black_box(RpcResult::Ready(answers::CAPABILITIES))
    }
}
