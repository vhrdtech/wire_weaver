//! Test API of `tests/client_routes`: a stream, an observed property and a sink of every kind (CLT-127, CLT-128,
//! CLT-129).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::Milli;
use ww_si::units::Volt;
use ww_si::{Fixed, Millis};

/// A voltage a board measures.
pub type Reading = Fixed<Volt, Milli, i16>;

#[ww_api_root]
#[effect(edit)]
trait Routes {
    /// A call beside the routes: gives `at` back.
    fn echo(at: Reading) -> Reading;

    /// Readings, one per `every`; gives the period the board takes, and refuses 0.
    #[stream(Reading)]
    fn readings(every: Millis<u16>) -> Result<Millis<u16>, PeriodError>;
    /// Bytes as they come, without a position.
    stream!(raw: [u8]);
    /// Readings of the channels 0 and 1.
    stream!(channels[]: Reading);
    /// Bytes received on a line; unit: byte.
    #[counted]
    stream!(rx: [u8]);
    /// Samples, kept by the board until they are acknowledged; unit: sample.
    #[stream(Sample, reliable)]
    fn samples(every: Millis<u16>) -> Result<Millis<u16>, PeriodError>;

    /// Observable, every sample too.
    property!(ro+observe+batched current: Reading);
    /// Observable.
    property!(rw+observe mode: Mode);
    /// A level of its own.
    ww_impl!(axis: Axis);

    /// Bytes without flow control.
    sink!(log: [u8]);
    /// Bytes of an image.
    #[credit]
    sink!(image: [u8]);
    /// Typed items; unit: item.
    #[credit]
    sink!(points: Point);

    /// Came with a later revision.
    #[since = "w1.1"]
    stream!(late: Reading);
}

#[ww_trait]
#[effect(edit)]
trait Axis {
    /// Observable, beside `is_moving` in one update.
    property!(ro+observe position: i32);
    /// Observable.
    property!(ro+observe is_moving: bool);
}

/// A sample of a reliable stream.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct Sample {
    /// Counts up from 0.
    pub nth: u32,
    /// What was measured.
    pub value: Reading,
}

/// A typed item of a sink.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct Point {
    /// To the right.
    pub x: i16,
    /// Up.
    pub y: i16,
}

/// What a board does.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy),
    ww_repr = u4
)]
pub enum Mode {
    /// Nothing.
    Idle,
    /// It works.
    Run,
}

/// Why a stream wasn't opened.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy),
    ww_repr = u4
)]
pub enum PeriodError {
    /// 0 ms.
    Zero,
}

ww_api::api_error!(PeriodError);
