---
level: advanced
---

# Units compared by meaning

A `Fixed<U, P, T, B>` or a `Point<O, Fixed<..>>` is its number on the wire. The unit `U`, the scale `P`, the bound
`B` and the [[origin]] `O` live in the type only. Changing one of them keeps the bytes, so nothing on the wire tells
an old reader that the number means something else now.

The [[evolution checker]] tells it instead, both in `ww api check` and in the [[client]] at connect time. The
[[API model]] carries the definition of every unit, scale and origin an API uses
([units in the model](../std_library/units_in_the_model.md), INT-13). The checker therefore compares them by what
they mean, not by their names (EVO-17). [Rules for data types](rules.md#units-scales-and-wrappers) have the short
version.

On its way to line 2, the temperature logger changed `Sample::temp` from 0.01 K to 0.001 K, and from an `i16` to an
`i32`. The checker names the scale as the cause. It also gives the factor between the
two [[steps]]:

```ww
--8<-- "docs/generated/thermo/check_break.txt:5:6"
```

## One step of the number

The unit and the scale of a `Fixed` together say what one [[step]] of its number is. That step is a [[dimension]]
and an exact factor in coherent SI. The checker multiplies them out on both sides and compares the result:

* **The same step, spelled differently**: compatible, listed as `same value`.
    * `Fixed<Volt, Milli, i32>` -> `Fixed<Volt, Pow10<-3>, i32>` (a [[prefix]] and the power of ten it is),
    * `Fixed<Volt, Milli, i32>` -> `Fixed<Per<Joule, Coulomb>, Pow10<-3>, i32>` (a named unit and its product),
    * `Fixed<Per<Meter, Second>, Milli, i32>` -> `Fixed<MeterPerSecond, Milli, i32>`,
    * `Fixed<Volt, Milli, i32>` -> `Fixed<MilliVolt, One, i32>` (a unit of your own with the prefix in it: unit and
      scale are compared together).
* **The same dimension, another factor**: breaking, under `Rule::Meaning`. The finding gives the factor, both exactly
  and rounded. For `Fixed<Per<Meter, Second>, One, i32>` -> `Fixed<KmPerHour, One, i32>` it reads:

    ```text
    the same bytes in another scale, 1 on the old version is 3.6 (exactly 1·18/5) on the new version, which would
    read it as 1
    ```

* **Another dimension** (`Fixed<Joule, ..>` -> `Fixed<Newton, ..>`): breaking, `another dimension`.

The Mars Climate Orbiter was lost to the second case: the ground software wrote impulse in lbf·s, the spacecraft read
it as N·s. The same numbers, each 4.45 times too small on the reader. As an API, with the pound-force of `ww_si`'s
`customary` units (STD-72):

```rust
// old version
fn set_impulse(impulse: Fixed<Times<PoundForce, Second>, One, i32>);
// new version
fn set_impulse(impulse: Fixed<Times<Newton, Second>, One, i32>);
```

The checker reports it in both directions, depending on who writes:

```text
Api::set_impulse: argument `impulse`: U of Fixed: marker units::Times<units::PoundForce, units::Second> on the old
version, units::Times<units::Newton, units::Second> on the new version: the same bytes in another scale, 1 on the old
version is 4.448222 (exactly 1·8896443230521/2000000000000) on the new version, which would read it as 1
```

A [[client]] in N·s refuses that [[resource]] of a device in lbf·s at connect time. It never reads the device's
numbers as they are.

## Units and scales of your own

Your [[API crate]] may declare a unit or scale itself, with `exact_units::unit!` or `exact_units::scale!`. The checker
compares such a unit by its definition too, even when every use kept its name.

Say a `MilliVolt` was defined by mistake as 1 V, and a later version corrects it to a thousandth of a volt. The
checker reports `unit MilliVolt redefined: the same bytes in another scale`. It does so both for the
[[unit marker]] itself and for every [[Fixed]] that uses it.

The symbol of a unit (`"mV"`) is how the unit is shown, not what it means, so a new symbol alone is compatible. A unit
that became a scale under the same name, or the reverse, is breaking.

## Units by convention

Some units are set by a physical condition, not by a definition: an inch of mercury at 32 °F, a Btu at 60 °F. The
scale of such a unit is the value a source prints. Its `unit!` line says so with `conventional("NIST SP 811", 2008)`,
and the model keeps that source (STD-72, see [imperial and US customary units](../std_library/customary.md)). A
[[Fixed]] in such a unit changes in one of three ways:

* **Its value updated** (a newer edition, other digits, the same name): compatible, the same unit. The checker lists
  it apart as `conventional value updated`, with both values and sources, and doesn't report the uses of the unit
  again:

    ```text
    type OwnInHg: 1 inHg = 3386.38 in SI, conventional (NIST SP 811, 2008) -> 1 inHg = 3386.389 in SI, conventional
    (NIST SP 811, 2024), conventional value updated
    ```

* **Defined became conventional, or back**: breaking, under `Rule::Meaning`. A value by convention is not the unit's
  definition, and the reader would take one for the other.
* **Another [[unit by convention]]** (`InchOfMercury32f` -> `InchOfMercury60f`): another unit, compared by its [[step]]
  as above.

## Quantities of one dimension

Some quantities share a [[dimension]] and still are not the same. A voltage gain V/V, a current gain A/A, a power
gain W/W and a duty cycle all have dimension one. A transimpedance V/A has the dimension of a resistance Ω (STD-68).
A height is not a width, and Hz is not Bq (UNIT-8).

A [[step]] of the number therefore carries the quantity of its unit next to its dimension and factor. `exact_units`
decides that quantity by its own rules, in `exact_units::quantity`:

* A quotient of one dimension keeps what cancelled, so V/V is a voltage ratio.
* `Ohm` measures a resistance: `quantity crate::quantities::Resistance` on its `unit!` line, the `quantity` of its
  `UnitDef` in the model.
* `Of<Height, Meter>` measures a height.
* Anything else measures its dimension's quantity, shown as `derived`.

The checker compares these quantities as follows:

* **Another quantity of one dimension** (`Per<Volt, Volt>` -> `Ratio` or `Per<Ampere, Ampere>`, `Per<Volt, Ampere>`
  -> `Ohm`, `Of<Height, Meter>` -> `Of<Width, Meter>` or `Meter`): breaking, under `Rule::Meaning`, with both
  quantities in the finding (`derived vs resistance, another kind of quantity`). The reader would take one for the
  other. A height read as a plain length is reported too, though `exact_units` converts it implicitly.
* **Another scale within a quantity** (`Per<Volt, Volt>` in `Milli` and in `Pow10<-3>`): the same value, as above.
* **A unit that gains a quantity of its own under its name**: compatible, as its values don't change. Examples are
  `Baud` once `exact_units` gave it `SymbolRate`, or a unit of your own. The checker lists it apart as
  `quantity derived -> quantity symbol rate, quantity of its own added`. Another quantity under the same name
  (`Resistance` -> `Impedance`) is breaking.

## Origins

An [[origin]] is where a [[point]]'s zero lies, such as `Celsius` at 273.15 K or a register formula of your own. Two
origins are the same when they have the same [[dimension]], reference, zero and period, in coherent SI. Otherwise the
reader would take every point for another position:

* **Another name for the same zero**: compatible. `Point<Celsius, ..>` -> `Point<OwnCelsius, ..>` with `OwnCelsius`
  your own origin at 273.15 K, shown as `°C` or not.
* **Another zero**: breaking. `Point<Celsius, ..>` -> `Point<BoardTemp, ..>` with `BoardTemp` at 298.15 K is
  `another zero (273.15 K vs 298.15 K)`; so is `Celsius` -> `AbsoluteZero`.
* **Another reference**: breaking. `Point<Vacuum, Fixed<Pascal, ..>>` -> `Point<Gauge, ..>` is `another reference
  (the unit's zero vs exact_units::AmbientPressure)`: a gauge pressure is against a pressure only known at run time.
* **Another period**: breaking. An [angle that wraps](https://exact.vhrd.tech/points/wrapping/) every turn and a
  position that doesn't are different things. `Angle<Degree>` and `Angle<Radian>` are the same origin (zero, one turn),
  so only the `Fixed`'s own unit counts there.
* **Another dimension** (`Point<Angle<Degree>, ..>` -> `Point<Celsius, ..>`): breaking.

How a point is shown (the origin's symbol, its shown unit) is not compared. The [[step]] of a point is its `Fixed`'s,
and the checker compares it as above: `Point<Celsius, Fixed<Kelvin, Centi, i16>>` -> `Point<Celsius, Fixed<Kelvin,
Milli, i16>>` is another scale.

## Bounds, wrapping and saturating

A [bound](rules.md#bounds) (`Range`, `RangeU64`, `RangeDec`) is compared by value. Any change of it is breaking for
the side that refuses the other's values. In the place of a bound, `Wrapping` and
`Saturating` ([the policy of a type](https://exact.vhrd.tech/maths/overflow/#the-policy-of-a-type)) say what
happens at the ends of the number:

* **`Saturating`**: the same values with the same meaning as `Unbounded`: compatible both ways.
* **`Wrapping`**: a position modulo its storage (a binary angle, a free-running counter). On one side only (`Unbounded`
  -> `Wrapping` or back) it is breaking, although the bytes are the same. The reader of a wrapping number takes `0`
  after `65535` for the next [[step]], a reader of a plain one for a jump back.
* **A plain number -> `Fixed<.., Wrapping>` or `Fixed<.., Saturating>`**: compatible, as any plain number to a
  `Fixed` of it.
* **`Range<..>` -> `Saturating`**: a bound widened, breaking as such.

A float `Fixed` with any bound but `MaybeNan` refuses NaN, `Unbounded` included (exact_units NUM-19), so `MaybeNan`
holds one value more:

* **`Unbounded` -> `MaybeNan`** or back: breaking for the side that refuses NaN.
* **A plain `f32` -> `Fixed<.., f32>`**: breaking, a plain float may be NaN; to `Fixed<.., f32, MaybeNan>` it is
  compatible.

## Markers compared by name

Some [[unit markers]] have no definition in the model. One is a unit struct of your own that is no `unit!`,
`scale!` or `origin!`. Another is any unit in a model saved before INT-13. The checker still compares such a unit
marker by name, with its own arguments. Two kinds of unit marker will get rules of their own once they are built:

* **Levels** (`Level<Kind, Ref>`, dBm, dBV, dBFS, STD-67): a level is a [[point]] against its reference. Another
  reference (1 mW vs 1 W, full scale of a sine vs a square) is breaking as another zero is. The same reference under
  another name is compatible.
* **Sentinels** (niche codes in the raw value, STD-66): a code with another meaning is breaking. So is a removed
  code, or a new code inside the old values. The reader would take the code for a value or the value for a code.

Until those rules exist, the checker errs on the breaking side. It treats a unit marker of a kind it doesn't know as
the same only when its definition is exactly the same.

## In code

The checks live in `wire_weaver_evolution::compat::TypeCheck`. They are the same for `ww api check`, for `Check` in
an [[API crate]]'s own test, and for `wire_weaver_client` at connect time. A compatible change with the same meaning
is listed in `Report::compatible`. It ends in `same value` for a unit, scale or [[origin]], and in `same bytes` for a
transparent wrapper; `compat::Unwrapped::same` holds which. The tests in
`crates/model/wire_weaver_evolution/src/tests/by_meaning.rs` run each case above.

## Where to go next

* [Several wire lines](multi_line_host.md) shows what a host does once the checker calls a change breaking. It
  talks to devices of each [[wire line]] with a [[client]] per line.
* [Rules for data types](rules.md#units-scales-and-wrappers) sums up these rules among the others.
