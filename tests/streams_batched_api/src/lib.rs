//! API of the batched stream tests (API-41): plain, counted and reliable streams whose items go in batches, one
//! `Series` per event, timed and untimed, and methods that make the device produce.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;

// --8<-- [start:api]
#[ww_api_root]
#[effect(edit)]
trait StreamsBatched {
    /// Plain batched stream: batches while a host has it open, nothing counted
    #[batched]
    stream!(plain: Sample);

    /// Counted batched stream; unit: sample
    #[counted]
    #[batched]
    stream!(counted: Sample);

    /// Reliable batched stream with an argument and a result; unit: sample
    #[stream(Sample, reliable, batched)]
    fn reliable(gain: i32) -> Result<(), SampleError>;

    /// Counted, untimed: a frame has its own number; unit: frame
    #[stream(Frame, counted, batched(untimed))]
    fn frames();

    /// Timed in ms in a u16 (API-61): wraps every 65.5 s on the device; unit: sample
    #[batched(time = ww_si::origins::DeviceMillis<u16>)]
    stream!(slow: Sample);
    // --8<-- [end:api]

    /// Device pushes `count` samples into `slow`, values counting from 0, `t` 1 ms apart from `t0`, and seals them
    fn produce_slow(count: u32, t0: ww_si::origins::DeviceMillis<u16>);

    /// Device pushes `count` samples into each timed stream (values counting on, `t` 40 µs apart from `t0_us`) and
    /// `count` frames
    fn produce(count: u32, t0_us: u32);
    /// Device seals the filling batches now
    fn flush();
}

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    series,
    final_structure,
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct Sample {
    pub value: i32,
}

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    series,
    final_structure,
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct Frame {
    pub number: u32,
    pub ok: bool,
}

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy),
    ww_repr = u4
)]
pub enum SampleError {
    /// Gain 0.
    ZeroGain,
}

ww_api::api_error!(SampleError);

/// `Batched`, the API as an async trait: a timed plain stream gives `Timed` items, a counted or reliable one
/// `Positioned` items (CLT-77).
#[cfg(feature = "local")]
mod local {
    wire_weaver::ww_codegen!(crate::StreamsBatched, local_trait = "Batched",);
}
#[cfg(feature = "local")]
pub use local::{Batched, BatchedByPath, BatchedDyn};

/// The batched streams in an optional trait (API-54): a server leaving it out has no polled streams to send for.
#[ww_api_root]
#[effect(edit)]
trait BatchedBoard {
    fn ping() -> u8;
    #[optional]
    ww_impl!(streams: StreamsBatched);
}
