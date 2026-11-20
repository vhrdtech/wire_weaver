//! Media per dispatcher: `flash_budget_api::Typed16` served with `media = one_queued`, see `src/media.rs`.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[macro_use]
#[path = "../flash_budget.rs"]
mod flash_budget;

#[macro_use]
#[path = "../media.rs"]
mod media;

media_server!(one_queued);
