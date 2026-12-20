//! Flash budget (API-66): a server of `flash_budget_api::Staged8`, see `src/flash_budget.rs`.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[macro_use]
#[path = "../flash_budget.rs"]
mod flash_budget;

use static_cell::ConstStaticCell;
use wire_weaver::prelude::*;

static STAGED: ConstStaticCell<api_impl::StagedState> =
    ConstStaticCell::new(api_impl::StagedState::new());

flash_budget_server!(
    Staged8,
    introspect = "no_docs",
    state: { staged: &'static mut api_impl::StagedState = STAGED.take() }
);

impl ServerState {
    fn staged_state(&mut self) -> &mut api_impl::StagedState {
        self.staged
    }

    base_handlers!();
    props!(
        (get_x0, set_x0),
        (get_x1, set_x1),
        (get_x2, set_x2),
        (get_x3, set_x3),
        (get_x4, set_x4),
        (get_x5, set_x5),
        (get_x6, set_x6),
        (get_x7, set_x7),
    );
}
