//! One API at three revisions of its wire line, a module each: [none] observes nothing, [some] observes `ticks`, and
//! [gained] observes every property, those of the level `bus` too. Resources, types and positions are the same in all.
#![no_std]

pub mod gained;
pub mod none;
pub mod some;
