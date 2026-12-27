//! APIs of the flash budget of a server (TEST-30, `examples_mcu/fw_budget --flash`, `just flash-budget`).
//!
//! Each root is built into its own server bin in `examples_mcu/mcu_qemu` (`qemu-flash-*`), and the budget is the
//! difference between their sizes:
//!
//! - [Floor]: one method, what any server costs.
//! - [Base]: two resources of each kind, at a level of its own; [BaseOnly] is just that level.
//! - `Calls8` / `Calls16`, `CallsArgs8` / `CallsArgs16`, `Props8` / `Props16`, `Streams8` / `Streams16`: [Base]
//!   at `base` plus 8 or 16 resources of one kind at the root, so `(size(*16) - size(*8)) / 8` is the cost of one
//!   more resource of that kind. Both have resources at the root, so the level's own code is the same in both and
//!   only the arms differ (against [BaseOnly], whose root holds only a level, the root's code changes shape too).
//! - `Staged8` / `Staged16` (API-66): the properties of `Props8` / `Props16`, staged: each with its shadow, and a commit
//!   that reaches all of them.
//! - `Typed8` / `Typed16`: calls with an argument and an output of their own types (`InN`, `OutN`), as in a real
//!   API, so their serdes is paid per resource too.
//! - `MaxLenBounds8` / `MaxLenBounds16` (SW-72): read-write properties of `MaxLen<&'i str, N>`, each resource a
//!   different bound, as a real API's bounded strings and lists rarely share one `N`.
//! - `Globals8` / `Globals16` (SRV-53): [Base] and 8 or 16 traits of one method each (`GlobalTraitN`), served with
//!   introspection off, so the device answers `GlobalFull` paths to them itself: the cost of one more trait in its
//!   global path lookup, on top of its level.
//! - [Arrayed] / [Keyed] (SRV-62): [Base] and a read-only property array, keyed in [Keyed]: the cost of one
//!   `keyed!`, its `index_of` and `key[]` dispatch (the `keys` stream's send helper is linked only where used).
//! - [Observed4] / [Batched4]: [Base] and 4 observed properties, plain or `+batched`. [Batched4] is built twice, with
//!   samples and with `observe_samples = false` (SRV-56), what that switch saves and what the `Batched` slots cost.
//! - [Outputs1] / [Outputs5] and [Held1] / [Held5] (SRV-118): levels with one output, without a declaration and with a
//!   hold and a safe value: what holds cost once, what each level adds, and that no declaration costs nothing.
//! - [Capable] (SRV-121): [Base] and a call that answers a list of structs with quantities, encoded on every call and from
//!   bytes made at build time.
//! - [Board3] / [HeldBoard3] (SRV-118): three such levels in an API that also observes and streams, for two servers.
//! - [ArmedBoard3] (SRV-122): [HeldBoard3] with the trait `ww_arming::Arming` in each level.
//!
//! Every resource of the first four kinds uses the same types, so their serdes is paid once, in [BaseOnly]: the
//! differences are the dispatcher's own bytes per resource. `Typed*` adds each resource's serdes, `MaxLenBounds*`
//! each resource's own `MaxLen<_, N>` monomorphisation.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::{Milli, Nano, One};
use ww_si::units::{Hertz, Sample, Second, Volt};
use ww_si::{Fixed, IndexFrom1, Range};

/// Resources of one kind the larger of a pair of roots has more than the smaller one.
pub const EXTRA: u32 = 8;

/// An argument and a property value.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Code(pub u16);

/// A call's output and a stream item.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Reading(pub u32);

// --8<-- [start:roots]
/// What any server costs: one method.
#[ww_api_root]
#[effect(edit)]
pub trait Floor {
    fn ping();
}

/// Two resources of each kind.
#[ww_trait]
#[effect(edit)]
pub trait Base {
    fn c0();
    fn c1();
    fn a0(code: Code) -> Reading;
    fn a1(code: Code) -> Reading;
    property!(rw p0: Code);
    property!(rw p1: Code);
    stream!(s0: Reading);
    stream!(s1: Reading);
}

/// [Base] alone, the reference of the `More*` roots.
#[ww_api_root]
pub trait BaseOnly {
    ww_impl!(base: Base);
}
// --8<-- [end:roots]

/// [Base] and 8 calls without arguments or output.
#[ww_api_root]
#[effect(edit)]
pub trait Calls8 {
    ww_impl!(base: Base);
    fn x0();
    fn x1();
    fn x2();
    fn x3();
    fn x4();
    fn x5();
    fn x6();
    fn x7();
}

/// [Base] and 16 calls without arguments or output.
#[ww_api_root]
#[effect(edit)]
pub trait Calls16 {
    ww_impl!(base: Base);
    fn x0();
    fn x1();
    fn x2();
    fn x3();
    fn x4();
    fn x5();
    fn x6();
    fn x7();
    fn x8();
    fn x9();
    fn x10();
    fn x11();
    fn x12();
    fn x13();
    fn x14();
    fn x15();
}

// --8<-- [start:calls_args8]
/// [Base] and 8 calls with an argument and an output.
#[ww_api_root]
#[effect(edit)]
pub trait CallsArgs8 {
    ww_impl!(base: Base);
    fn x0(code: Code) -> Reading;
    fn x1(code: Code) -> Reading;
    fn x2(code: Code) -> Reading;
    fn x3(code: Code) -> Reading;
    fn x4(code: Code) -> Reading;
    fn x5(code: Code) -> Reading;
    fn x6(code: Code) -> Reading;
    fn x7(code: Code) -> Reading;
}
// --8<-- [end:calls_args8]

/// [Base] and 16 calls with an argument and an output.
#[ww_api_root]
#[effect(edit)]
pub trait CallsArgs16 {
    ww_impl!(base: Base);
    fn x0(code: Code) -> Reading;
    fn x1(code: Code) -> Reading;
    fn x2(code: Code) -> Reading;
    fn x3(code: Code) -> Reading;
    fn x4(code: Code) -> Reading;
    fn x5(code: Code) -> Reading;
    fn x6(code: Code) -> Reading;
    fn x7(code: Code) -> Reading;
    fn x8(code: Code) -> Reading;
    fn x9(code: Code) -> Reading;
    fn x10(code: Code) -> Reading;
    fn x11(code: Code) -> Reading;
    fn x12(code: Code) -> Reading;
    fn x13(code: Code) -> Reading;
    fn x14(code: Code) -> Reading;
    fn x15(code: Code) -> Reading;
}

/// [Base] and 8 read-write properties.
#[ww_api_root]
#[effect(edit)]
pub trait Props8 {
    ww_impl!(base: Base);
    property!(rw x0: Code);
    property!(rw x1: Code);
    property!(rw x2: Code);
    property!(rw x3: Code);
    property!(rw x4: Code);
    property!(rw x5: Code);
    property!(rw x6: Code);
    property!(rw x7: Code);
}

/// [Base] and 16 read-write properties.
#[ww_api_root]
#[effect(edit)]
pub trait Props16 {
    ww_impl!(base: Base);
    property!(rw x0: Code);
    property!(rw x1: Code);
    property!(rw x2: Code);
    property!(rw x3: Code);
    property!(rw x4: Code);
    property!(rw x5: Code);
    property!(rw x6: Code);
    property!(rw x7: Code);
    property!(rw x8: Code);
    property!(rw x9: Code);
    property!(rw x10: Code);
    property!(rw x11: Code);
    property!(rw x12: Code);
    property!(rw x13: Code);
    property!(rw x14: Code);
    property!(rw x15: Code);
}

/// [Base] and 8 staged read-write properties, the same resources as [Props8].
#[ww_api_root]
#[effect(edit)]
pub trait Staged8 {
    ww_impl!(base: Base);
    #[staged]
    property!(rw x0: Code);
    #[staged]
    property!(rw x1: Code);
    #[staged]
    property!(rw x2: Code);
    #[staged]
    property!(rw x3: Code);
    #[staged]
    property!(rw x4: Code);
    #[staged]
    property!(rw x5: Code);
    #[staged]
    property!(rw x6: Code);
    #[staged]
    property!(rw x7: Code);
}

/// [Base] and 16 staged read-write properties, the same resources as [Props16].
#[ww_api_root]
#[effect(edit)]
pub trait Staged16 {
    ww_impl!(base: Base);
    #[staged]
    property!(rw x0: Code);
    #[staged]
    property!(rw x1: Code);
    #[staged]
    property!(rw x2: Code);
    #[staged]
    property!(rw x3: Code);
    #[staged]
    property!(rw x4: Code);
    #[staged]
    property!(rw x5: Code);
    #[staged]
    property!(rw x6: Code);
    #[staged]
    property!(rw x7: Code);
    #[staged]
    property!(rw x8: Code);
    #[staged]
    property!(rw x9: Code);
    #[staged]
    property!(rw x10: Code);
    #[staged]
    property!(rw x11: Code);
    #[staged]
    property!(rw x12: Code);
    #[staged]
    property!(rw x13: Code);
    #[staged]
    property!(rw x14: Code);
    #[staged]
    property!(rw x15: Code);
}

/// [Base] and 8 streams.
#[ww_api_root]
pub trait Streams8 {
    ww_impl!(base: Base);
    stream!(x0: Reading);
    stream!(x1: Reading);
    stream!(x2: Reading);
    stream!(x3: Reading);
    stream!(x4: Reading);
    stream!(x5: Reading);
    stream!(x6: Reading);
    stream!(x7: Reading);
}

/// [Base] and 16 streams.
#[ww_api_root]
pub trait Streams16 {
    ww_impl!(base: Base);
    stream!(x0: Reading);
    stream!(x1: Reading);
    stream!(x2: Reading);
    stream!(x3: Reading);
    stream!(x4: Reading);
    stream!(x5: Reading);
    stream!(x6: Reading);
    stream!(x7: Reading);
    stream!(x8: Reading);
    stream!(x9: Reading);
    stream!(x10: Reading);
    stream!(x11: Reading);
    stream!(x12: Reading);
    stream!(x13: Reading);
    stream!(x14: Reading);
    stream!(x15: Reading);
}

/// [Base] and 8 calls with arguments and outputs of their own types.
#[ww_api_root]
#[effect(edit)]
pub trait Typed8 {
    ww_impl!(base: Base);
    fn x0(arg: In0) -> Out0;
    fn x1(arg: In1) -> Out1;
    fn x2(arg: In2) -> Out2;
    fn x3(arg: In3) -> Out3;
    fn x4(arg: In4) -> Out4;
    fn x5(arg: In5) -> Out5;
    fn x6(arg: In6) -> Out6;
    fn x7(arg: In7) -> Out7;
}

/// [Base] and 16 calls with arguments and outputs of their own types.
#[ww_api_root]
#[effect(edit)]
pub trait Typed16 {
    ww_impl!(base: Base);
    fn x0(arg: In0) -> Out0;
    fn x1(arg: In1) -> Out1;
    fn x2(arg: In2) -> Out2;
    fn x3(arg: In3) -> Out3;
    fn x4(arg: In4) -> Out4;
    fn x5(arg: In5) -> Out5;
    fn x6(arg: In6) -> Out6;
    fn x7(arg: In7) -> Out7;
    fn x8(arg: In8) -> Out8;
    fn x9(arg: In9) -> Out9;
    fn x10(arg: In10) -> Out10;
    fn x11(arg: In11) -> Out11;
    fn x12(arg: In12) -> Out12;
    fn x13(arg: In13) -> Out13;
    fn x14(arg: In14) -> Out14;
    fn x15(arg: In15) -> Out15;
}

/// [Base] and 8 read-write properties of `MaxLen<&'i str, N>`, a different `N` each (SW-72): every bound is
/// monomorphised on its own, as `&str` at N = 16, 32, 64, 128 is in Portwright.
#[ww_api_root]
#[effect(edit)]
pub trait MaxLenBounds8 {
    ww_impl!(base: Base);
    property!(rw x0: MaxLen<&'i str, 4>);
    property!(rw x1: MaxLen<&'i str, 8>);
    property!(rw x2: MaxLen<&'i str, 12>);
    property!(rw x3: MaxLen<&'i str, 16>);
    property!(rw x4: MaxLen<&'i str, 20>);
    property!(rw x5: MaxLen<&'i str, 24>);
    property!(rw x6: MaxLen<&'i str, 28>);
    property!(rw x7: MaxLen<&'i str, 32>);
}

/// [Base] and 16 read-write properties of `MaxLen<&'i str, N>`, a different `N` each (SW-72).
#[ww_api_root]
#[effect(edit)]
pub trait MaxLenBounds16 {
    ww_impl!(base: Base);
    property!(rw x0: MaxLen<&'i str, 4>);
    property!(rw x1: MaxLen<&'i str, 8>);
    property!(rw x2: MaxLen<&'i str, 12>);
    property!(rw x3: MaxLen<&'i str, 16>);
    property!(rw x4: MaxLen<&'i str, 20>);
    property!(rw x5: MaxLen<&'i str, 24>);
    property!(rw x6: MaxLen<&'i str, 28>);
    property!(rw x7: MaxLen<&'i str, 32>);
    property!(rw x8: MaxLen<&'i str, 36>);
    property!(rw x9: MaxLen<&'i str, 40>);
    property!(rw x10: MaxLen<&'i str, 44>);
    property!(rw x11: MaxLen<&'i str, 48>);
    property!(rw x12: MaxLen<&'i str, 52>);
    property!(rw x13: MaxLen<&'i str, 56>);
    property!(rw x14: MaxLen<&'i str, 60>);
    property!(rw x15: MaxLen<&'i str, 64>);
}

/// The argument of `x0` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In0 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x0` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out0 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x1` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In1 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x1` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out1 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x2` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In2 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x2` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out2 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x3` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In3 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x3` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out3 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x4` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In4 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x4` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out4 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x5` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In5 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x5` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out5 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x6` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In6 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x6` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out6 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x7` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In7 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x7` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out7 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x8` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In8 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x8` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out8 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x9` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In9 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x9` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out9 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x10` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In10 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x10` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out10 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x11` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In11 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x11` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out11 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x12` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In12 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x12` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out12 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x13` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In13 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x13` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out13 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x14` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In14 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x14` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out14 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// The argument of `x15` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct In15 {
    pub code: Code,
    pub flag: bool,
}

/// The output of `x15` of the `Typed*` roots.
#[derive_shrink_wrap(borrowed, derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Out15 {
    pub reading: Reading,
    pub code: Option<Code>,
}

/// [Base] and 8 traits of one method each, reachable by a global trait path (SRV-53): served with introspection
/// off, so the device looks a `GlobalFull` path up itself.
#[ww_api_root]
pub trait Globals8 {
    ww_impl!(base: Base);
    ww_impl!(g0: GlobalTrait0);
    ww_impl!(g1: GlobalTrait1);
    ww_impl!(g2: GlobalTrait2);
    ww_impl!(g3: GlobalTrait3);
    ww_impl!(g4: GlobalTrait4);
    ww_impl!(g5: GlobalTrait5);
    ww_impl!(g6: GlobalTrait6);
    ww_impl!(g7: GlobalTrait7);
}

/// [Base] and 16 traits of one method each, reachable by a global trait path (SRV-53).
#[ww_api_root]
pub trait Globals16 {
    ww_impl!(base: Base);
    ww_impl!(g0: GlobalTrait0);
    ww_impl!(g1: GlobalTrait1);
    ww_impl!(g2: GlobalTrait2);
    ww_impl!(g3: GlobalTrait3);
    ww_impl!(g4: GlobalTrait4);
    ww_impl!(g5: GlobalTrait5);
    ww_impl!(g6: GlobalTrait6);
    ww_impl!(g7: GlobalTrait7);
    ww_impl!(g8: GlobalTrait8);
    ww_impl!(g9: GlobalTrait9);
    ww_impl!(g10: GlobalTrait10);
    ww_impl!(g11: GlobalTrait11);
    ww_impl!(g12: GlobalTrait12);
    ww_impl!(g13: GlobalTrait13);
    ww_impl!(g14: GlobalTrait14);
    ww_impl!(g15: GlobalTrait15);
}

/// Trait 0 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait0 {
    fn m();
}

/// Trait 1 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait1 {
    fn m();
}

/// Trait 2 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait2 {
    fn m();
}

/// Trait 3 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait3 {
    fn m();
}

/// Trait 4 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait4 {
    fn m();
}

/// Trait 5 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait5 {
    fn m();
}

/// Trait 6 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait6 {
    fn m();
}

/// Trait 7 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait7 {
    fn m();
}

/// Trait 8 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait8 {
    fn m();
}

/// Trait 9 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait9 {
    fn m();
}

/// Trait 10 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait10 {
    fn m();
}

/// Trait 11 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait11 {
    fn m();
}

/// Trait 12 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait12 {
    fn m();
}

/// Trait 13 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait13 {
    fn m();
}

/// Trait 14 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait14 {
    fn m();
}

/// Trait 15 of the `Globals*` roots.
#[ww_trait]
#[effect(edit)]
pub trait GlobalTrait15 {
    fn m();
}

/// [Base] and 4 plain observed properties.
#[ww_api_root]
pub trait Observed4 {
    ww_impl!(base: Base);
    property!(ro+observe x0: i32);
    property!(ro+observe x1: i32);
    property!(ro+observe x2: i32);
    property!(ro+observe x3: i32);
}

/// [Base] and 4 `+batched` observed properties, the same resources as [Observed4].
#[ww_api_root]
pub trait Batched4 {
    ww_impl!(base: Base);
    property!(ro+observe+batched x0: i32);
    property!(ro+observe+batched x1: i32);
    property!(ro+observe+batched x2: i32);
    property!(ro+observe+batched x3: i32);
}

/// [Base] and a read-only property array, the reference of [Keyed].
#[ww_api_root]
pub trait Arrayed {
    ww_impl!(base: Base);
    property!(ro item[]: Code);
}

/// [Arrayed] with its array keyed (SRV-62): the difference is what one `keyed!` costs, `index_of` and `key[]`.
#[ww_api_root]
pub trait Keyed {
    ww_impl!(base: Base);
    property!(ro item[]: Code);
    keyed!(item by Code);
}

/// [Base] and a call whose answer never changes, a list of structs with quantities (SRV-121).
#[ww_api_root]
#[effect(read)]
pub trait Capable {
    ww_impl!(base: Base);
    /// What the converter and its channels can do.
    fn capabilities() -> Capabilities<'i>;
}

/// The answer of [Capable].
#[derive_shrink_wrap(derive(Debug, Clone, PartialEq))]
pub struct Capabilities<'i> {
    pub sample_rate_max: Fixed<Hertz, One, u32>,
    pub sampling_times: RefVec<'i, Fixed<Second, Nano, u32>>,
    pub channels: RefVec<'i, ChannelCapability<'i>>,
}

/// One channel of [Capabilities].
#[derive_shrink_wrap(derive(Debug, Clone, PartialEq))]
pub struct ChannelCapability<'i> {
    pub input: Input,
    pub pin: &'i str,
    pub full_scale: FullScale,
    pub differential_with: Option<Input>,
}

/// An input of the converter, from 1.
pub type Input = IndexFrom1<Sample, u8, Range<1, 20>>;
/// The highest voltage a channel reads.
pub type FullScale = Fixed<Volt, Milli, u16, Range<0, 5000>>;

/// Who holds the resource in [RefuseTyped]: the typed detail of its refusal (API-80).
#[derive_shrink_wrap(
    borrowed,
    derive(Debug, PartialEq, Eq, Clone, Copy),
    ww_repr = unib32
)]
pub enum Holder {
    /// the LEDs
    Leds,
    /// the console
    Console,
}

// --8<-- [start:detail_roots]
/// A call that is always refused with `InUse` and a text detail: the root without a detail type.
#[ww_api_root]
#[effect(edit)]
pub trait RefuseText {
    fn locked();
}

/// The same call, refused with `InUse` and a `Holder` as the typed detail (API-80).
#[ww_api_root(detail = Holder)]
#[effect(edit)]
pub trait RefuseTyped {
    fn locked();
}
// --8<-- [end:detail_roots]

/// One output that declares nothing, what [Held1] is compared with (SRV-118).
#[ww_trait]
#[effect(actuate)]
pub trait Output {
    /// Whether the output is on
    property!(rw on: bool);
}

/// [Output] with a hold and a safe value.
#[ww_trait]
#[lifecycle(hold = required, time = "500 ms")]
#[effect(actuate)]
pub trait HeldOutput {
    /// Whether the output is on
    #[safe(false)]
    property!(rw on: bool);
}

/// One level without a declaration.
#[ww_api_root]
pub trait Outputs1 {
    ww_impl!(o0: Output);
}

/// Five levels without a declaration.
#[ww_api_root]
pub trait Outputs5 {
    ww_impl!(o0: Output);
    ww_impl!(o1: Output);
    ww_impl!(o2: Output);
    ww_impl!(o3: Output);
    ww_impl!(o4: Output);
}

/// One level that can be held.
#[ww_api_root]
pub trait Held1 {
    ww_impl!(o0: HeldOutput);
}

/// Five levels that can be held.
#[ww_api_root]
pub trait Held5 {
    ww_impl!(o0: HeldOutput);
    ww_impl!(o1: HeldOutput);
    ww_impl!(o2: HeldOutput);
    ww_impl!(o3: HeldOutput);
    ww_impl!(o4: HeldOutput);
}

/// Three levels without a declaration, an observed property and a stream: the device [HeldBoard3] is compared with.
#[ww_api_root]
pub trait Board3 {
    ww_impl!(o0: Output);
    ww_impl!(o1: Output);
    ww_impl!(o2: Output);
    property!(ro+observe level: i32);
    stream!(readings: Reading);
}

/// [Board3] whose levels can be held.
#[ww_api_root]
pub trait HeldBoard3 {
    ww_impl!(o0: HeldOutput);
    ww_impl!(o1: HeldOutput);
    ww_impl!(o2: HeldOutput);
    property!(ro+observe level: i32);
    stream!(readings: Reading);
}

/// [HeldOutput] that a program arms through the trait `Arming`.
#[ww_trait]
#[lifecycle(hold = required, time = "500 ms")]
#[effect(actuate)]
pub trait ArmedOutput {
    /// Who has the output
    ww_impl!(arming: ww_arming::Arming);
    /// Whether the output is on
    #[safe(false)]
    property!(rw on: bool);
}

/// [HeldBoard3] with [ArmedOutput].
#[ww_api_root]
pub trait ArmedBoard3 {
    ww_impl!(o0: ArmedOutput);
    ww_impl!(o1: ArmedOutput);
    ww_impl!(o2: ArmedOutput);
    property!(ro+observe level: i32);
    stream!(readings: Reading);
}
