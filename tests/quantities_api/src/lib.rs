//! `ww_si` quantities in an API, as dynamic clients see them (CLT-31): a named unit, a `Series` of `Timed` values, a
//! compound unit (`Per`), a unit marker of this crate, declared with `unit!` so clients know it (INT-13), and a value whose unit is only known
//! at run time (`AnyQuantity`, STD-37), and values with unit, prefix and storage fixed at compile time (`Fixed`,
//! STD-55), written with and without their default bounds, and points against an origin of this crate and an angle
//! (STD-64). `Fixed` values, indices and sequence numbers as clients show, parse and check them (CLT-54): a property, a
//! method argument and return, a stream item. Units that measure a quantity of ISO 80000's tree (`Of`, `Phase`, `Ohm`,
//! UNIT-8).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_api::shrink_wrap::Series;
use ww_si::codec::video::{Narrow10, NarrowSignal10, Pq};
use ww_si::codec::{Coded, MuLaw, Transfer};
use ww_si::origins::{Angle, Celsius};
use ww_si::prefix::{
    Centi, Deca, Deci, FullScale, Kibi, Micro, Milli, One, Pow2, Product, Quotient, Rational,
};
use ww_si::quantities::{Height, Width};
use ww_si::systems::Gaussian;
use ww_si::systems::gaussian::{Gauss, quantities::GaussianFluxDensity};
use ww_si::units::{
    self, AngularVelocity, Byte, Degree, Frame, Item, Meter, Of, Per, Ratio, Sample, Second, Times,
    Torque, Watt,
};
use ww_si::{
    Ampere, AnyQuantity, Fixed, Index, IndexFrom1, MaybeNan, Micros, Offset, Point, Quantity,
    Range, RangeDec, Seq, Timed, Unbounded, Volt,
};
use ww_si::{RunScale, Scaled, Ticks};

#[ww_api_root]
#[effect(edit)]
trait Quantities {
    property!(rw voltage: Volt);
    /// A supply rail, `0 V ..= 3.3 V` whatever prefix a value is sent with (STD-59)
    property!(rw rail: Quantity<units::Volt, RangeDec<0, 33, -1>>);
    /// A duty cycle in steps of 1/65535: an `Exact` prefix (STD-59)
    property!(ro duty: Quantity<Ratio>);
    /// Current history with device time
    fn history() -> Series<'i, Timed<Ampere>>;
    /// Viscous damping: torque per angular velocity
    property!(rw damping: Quantity<Per<Torque, AngularVelocity>>);
    // --8<-- [start:unit_items]
    property!(rw speed: Quantity<Rpm>);
    /// The fan's speed in another crate's `Rpm`: the model lists both units, told apart by their crate (UNIT-7)
    property!(rw fan: Quantity<fan_api::Rpm>);
    // --8<-- [end:unit_items]
    /// A sensor input whose unit is set by configuration, sent with every value (STD-37)
    property!(rw sensor: AnyQuantity<'i>);
    /// `B` left out: the walker fills in `Unbounded`
    // --8<-- [start:fixed_items]
    property!(rw timeout: Fixed<Second, Milli, u16>);
    /// The same type with `B` written out
    property!(rw timeout_full: Fixed<Second, Milli, u16, Unbounded>);
    property!(rw window: Fixed<Second, Milli, u16, Range<1, 5000>>);
    // --8<-- [end:fixed_items]
    /// A reading in mV as a float: never NaN, ±∞ allowed (NUM-19)
    property!(rw sense: Fixed<units::Volt, Milli, f32>);
    /// The same reading where NaN is a value: "no reading" (NUM-19)
    property!(rw raw_sense: Fixed<units::Volt, Milli, f32, MaybeNan>);
    // --8<-- [start:series_items]
    /// Sizes with device time, `B` left out inside `Timed` and a `Series`
    fn sizes() -> Series<'i, Timed<Fixed<Byte, One, u32>>>;
    /// Through an alias, `B` left out
    fn ticks() -> Series<'i, Timed<Micros<u32>>>;
    // --8<-- [end:series_items]
    /// A 12-bit ADC at 3.3 V: one step is 3.3/4096 V
    property!(ro adc: Fixed<units::Volt, FullScale<Rational<33, 10>, 12>, u16>);
    /// A gyro at 70 mdps per step, a scale marker of this crate (INT-13)
    property!(ro gyro: Fixed<DegreePerSecond, Mdps70, i16>);
    /// A speed written the long way round: (1/s)·m, the same unit as m/s
    property!(ro belt: Fixed<Times<Per<Ratio, Second>, Meter>, Milli, u16>);
    /// A board's temperature register, an origin of this crate (INT-13): raw / 256 + 25 °C
    property!(ro board_temp: Point<BoardTemp, Fixed<units::Kelvin, Rational<1, 256>, i16>>);
    /// A heading in 0.01° that wraps at 360°
    property!(ro heading: Point<Angle<Degree>, Fixed<Degree, Centi, u16>>);
    // --8<-- [start:coded_items]
    /// A telephone line's sample, one G.711 μ-law byte: a non-linear code of the 14-bit linear sample (LVL-6)
    property!(rw voice: Coded<MuLaw, Fixed<Ratio, Pow2<-13>, i16>, u8>);
    /// A pixel's luma, a 10-bit narrow-range PQ code: the code's signal E′ is `Narrow10`'s, the display light it
    /// means is the PQ transfer curve's (STD-112)
    property!(rw luma: Coded<Transfer<Narrow10, Pq>, NarrowSignal10, u16>);
    // --8<-- [end:coded_items]
    /// The shaft's angle in 0.01° from the encoder's index pulse, a reference of this crate known only at run time
    /// (STD-108)
    property!(ro shaft: Point<Shaft, Fixed<Degree, Centi, i32>>);
    /// Time since boot in µs: past what an `f64` holds exactly
    property!(rw uptime: Fixed<Second, Micro, u64>);
    /// A buffer's size, in a binary prefix
    property!(rw buffer: Fixed<Byte, Kibi, u16>);
    /// Waits `delay`, at most 5 s, and returns it in ms
    fn wait(delay: Fixed<Second, Micro, u32, Range<0, 5000000>>) -> Fixed<Second, Milli, u32>;
    /// ADC readings in mV
    stream!(samples: Fixed<units::Volt, Milli, i16>);
    /// The input, 1 to 4 as printed on the board
    property!(rw input: IndexFrom1<Item, u8, Range<1, 4>>);
    /// Position in the capture buffer
    property!(rw sample: Index<Sample, u32>);
    /// The last frame's sequence number
    property!(rw frame: Seq<Frame, u16>);
    /// A count of widgets, a marker with no `unit!` of its own: always the plain number, with or without
    /// [ww_json]'s strict units, since there is no symbol to require (P2401#14dec-2328)
    property!(rw widgets: Index<Widget, u16>);
    /// mV times mA, as `Fixed * Fixed` gives it (STD-83): one step is 1 µW, the scale `Product<Milli, Milli>`
    property!(ro power: Fixed<Watt, Product<Milli, Milli>, i32>);
    /// mV per µA, as `Fixed / Fixed` gives it (STD-83): one step is 1 kV/A, the scale `Quotient<Milli, Micro>`
    property!(ro transimpedance: Fixed<Per<units::Volt, units::Ampere>, Quotient<Milli, Micro>, i32>);
    /// A rack's height in mm: a quantity of ISO 80000's tree, a length but not a width (UNIT-8)
    property!(ro height: Fixed<Of<Height, Meter>, Milli, u16>);
    /// The rack's width, of one dimension with its height
    property!(ro width: Fixed<Of<Width, Meter>, Milli, u16>);
    /// A shunt: `Ohm`'s line names its quantity, a resistance, which a transimpedance V/A is not
    property!(ro shunt: Fixed<units::Ohm, Milli, u16>);
    /// An NCO's phase in 0.01°: `Phase<Degree>` is `Of<PhaseAngle, Degree>`, not a mechanical angle
    property!(ro phase: Fixed<units::Phase<Degree>, Centi, u16>);
    /// A magnetometer in mG: a unit of Gaussian, not of SI (exact_units UNIT-9)
    property!(ro field: Fixed<Gauss, Milli, i16>);
    /// The same field in this crate's gamma, 10⁻⁵ G, a unit declared in Gaussian
    property!(ro survey: Fixed<Gamma, One, i32>);
    /// A video stream's time base, read from its headers: a scale known only at run time (exact_units NUM-42)
    property!(ro time_base: RunScale);
    /// The last frame's presentation time, in ticks of that time base
    property!(ro pts: Ticks<u64>);
    /// A quantizer's step in volts, set per channel at run time
    property!(ro step: Scaled<units::Volt, u16>);
    /// A zoom in tenths: a ratio with this prefix has no symbol and is written with an exponent, `35e-1` (INT-14)
    property!(ro zoom: Fixed<Ratio, Deci, u16, Range<10, 1000>>);
    /// A gain in tens as a float, written `3.5e1`
    property!(ro gain: Fixed<Ratio, Deca, f32>);
}

// --8<-- [start:own_origin]
ww_si::origin! {
    /// The board's temperature sensor reads 0 at 25 °C
    pub struct BoardTemp { above: Celsius, offset: Offset::int(25) }
}
// --8<-- [end:own_origin]

// --8<-- [start:reference]
/// The shaft encoder's index pulse: where it lies is known only at run time, so angles from it convert to no other
/// reference without that value (STD-108)
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct IndexPulse;

impl ww_si::Reference for IndexPulse {
    const ID: ww_si::MarkerId<'static> = ww_si::MarkerId {
        crate_name: "quantities_api",
        name: "IndexPulse",
    };
    const NAME: &'static str = "index pulse";
    const HOW: ww_si::ReferenceHow = ww_si::ReferenceHow::RunTime;
}

ww_si::origin! {
    /// The shaft's angle from the encoder's index pulse
    pub struct Shaft { unit: Degree, symbol: "° from index", offset: Offset::ZERO, reference: IndexPulse }
}
// --8<-- [end:reference]

/// A counting marker with no `unit!`: hand-written, or from a bundle older than INT-13 (`widgets`,
/// P2401#14dec-2328)
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Widget;

// --8<-- [start:own_units]
ww_si::unit! {
    /// Revolutions per minute: π/30 rad/s
    pub struct Rpm = "rpm", [rad 1, s -1], Exact(1 / 30, pi 1);
    /// The gamma of magnetic surveys, 10⁻⁵ G: a unit of Gaussian (exact_units UNIT-9)
    pub struct Gamma = "γ" (ascii "gamma", long "gamma"), [Gaussian: g 1/2, cm -1/2, s -1] quantity GaussianFluxDensity, Pow10(-5);
}
// --8<-- [end:own_units]

// --8<-- [start:scale_marker]
/// Degrees per second, a gyro's rate
pub type DegreePerSecond = Per<Degree, Second>;

ww_si::scale! {
    /// One step of a gyro, 70 mdps
    pub struct Mdps70 = "", Exact(70 / 1000);
}
// --8<-- [end:scale_marker]
