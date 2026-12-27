//! EVO-17: units, scales and origins compared by what they mean, from the definitions the API model carries (INT-13),
//! not by their names. The same value under another name is compatible; the same bytes with another factor, zero or
//! period is breaking, also when nothing else changed (the Mars Climate Orbiter's lbf·s read as N·s).

use super::*;
use ww_self::ApiLevelLocationOwned;

fn ww_si_dep() -> String {
    let path = base_dir("ww_si");
    format!(
        "ww_si = {{ path = {:?}, features = [\"customary\"] }}\n",
        path.canonicalize().unwrap()
    )
}

/// Units and origins of the API's own crate, declared as a user would (`unit!` / `origin!` lines the walker reads).
/// The pound-force is the catalogue's (STD-72). The inch of mercury is NIST SP 811's value by convention at 32 °F.
const OWN_MARKERS: &str = r#"
    ww_si::unit! {
        /// Inch of mercury at 32 °F, of the crate's own.
        pub struct OwnInHg = "inHg", [kg 1, m -1, s -2], Exact(338638 / 1, pow10 -2), conventional("NIST SP 811", 2008);
        /// Metres per second as a unit of its own.
        pub struct MeterPerSecond = "m/s", [m 1, s -1];
        /// Kilometres per hour: 1000 m / 3600 s.
        pub struct KmPerHour = "km/h", [m 1, s -1], Exact(5 / 18);
        /// Millivolts as a unit of their own.
        pub struct MilliVolt = "mV", [kg 1, m 2, s -3, a -1], Pow10(-3);
        /// Ohms of the crate's own, of no quantity beyond the dimension.
        pub struct OwnOhm = "Ω", [kg 1, m 2, s -3, a -2];
    }

    ww_si::quantity! {
        /// A resistance of the crate's own, a kind of its own.
        pub struct Resistance = kind [kg 1, m 2, s -3, a -2];
        /// An impedance's magnitude, another kind of one dimension.
        pub struct Impedance = kind [kg 1, m 2, s -3, a -2];
    }

    ww_si::origin! {
        /// The same zero as `Celsius`, under another name.
        pub struct OwnCelsius { unit: Kelvin, symbol: "°C", offset: Offset::decimal(27315, -2) }
    }

    ww_si::origin! {
        /// A register reading 0 at 25 °C.
        pub struct BoardTemp { above: Celsius, offset: Offset::int(25) }
    }
"#;

/// An API using `ty` for a method argument (the host writes it), a read-only property (the device writes it) and a
/// struct field; `markers` is added to the crate (its own unit and origin declarations).
fn api_with(ty: &str, markers: &str) -> String {
    format!(
        r#"
        use ww_si::{{Fixed, Offset, Point}};
        use ww_si::exact_units::{{Finite, MaybeNan, Saturating, Wrapping}};
        use ww_si::origins::{{Angle, Celsius}};
        use ww_si::prefix::{{Centi, Milli, One, Pow10}};
        use ww_si::units::{{Coulomb, Degree, Joule, Kelvin, Meter, Newton, Pascal, Per, PoundForce, Radian, Second, Times, Volt}};

        #[ww_api_root(wire = "w1.0")]
        #[effect(edit)]
        pub trait Api {{
            fn set(shared: {ty});
            property!(ro uptime: {ty});
        }}

        #[derive_shrink_wrap]
        pub struct Sample {{
            pub at: {ty},
        }}

        {markers}
    "#
    )
}

fn api(ty: &str) -> String {
    api_with(ty, OWN_MARKERS)
}

fn report_of(old: &str, new: &str) -> Report {
    let dep = ww_si_dep();
    compare(
        &load_with("0.1.0", old, &dep),
        &load_with("0.1.0", new, &dep),
    )
    .unwrap()
}

fn report(old: &str, new: &str) -> Report {
    report_of(&api(old), &api(new))
}

fn assert_meaning(report: &Report, contains: &str) {
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
    assert!(
        report
            .breaking
            .iter()
            .any(|f| f.rule == Rule::Meaning && f.contains(contains)),
        "no Meaning finding with '{contains}' in {:#?}",
        report.breaking
    );
}

/// Compatible both ways, each use reported as the same value.
fn assert_same_value(old: &str, new: &str) {
    for (from, to) in [(old, new), (new, old)] {
        let report = report(from, to);
        assert_eq!(
            report.change,
            Change::Compatible,
            "{from} -> {to}: {report:#?}"
        );
        assert!(
            report
                .compatible
                .iter()
                .any(|c| c.starts_with("Api::set: argument `shared`: ")
                    && c.ends_with(", same value")),
            "{from} -> {to}: {:#?}",
            report.compatible
        );
    }
}

/// The Mars Climate Orbiter: impulse in lbf·s on one side, N·s on the other. The same bytes, a number 4.45 times too
/// small on the reader: breaking, with the exact factor in the finding.
#[test]
fn mars_climate_orbiter() {
    let lbf_s = "Fixed<Times<PoundForce, Second>, One, i32>";
    let n_s = "Fixed<Times<Newton, Second>, One, i32>";
    assert_eq!(report(lbf_s, lbf_s).change, Change::None);
    let report_ = report(lbf_s, n_s);
    assert_meaning(
        &report_,
        "Api::set: argument `shared`: U of Fixed: marker units::Times<units::PoundForce, units::Second> on the old \
         version, units::Times<units::Newton, units::Second> on the new version: the same bytes in another scale, 1 \
         on the old version is 4.448222 (exactly 1·",
    );
    // the property, written by the device: from the new version to the old one
    assert_meaning(
        &report_,
        "Api::uptime: U of Fixed: marker units::Times<units::Newton, units::Second> on the new version, \
         units::Times<units::PoundForce, units::Second> on the old version: the same bytes in another scale, 1 on the new \
         version is 0.224809 (exactly 1·",
    );
    // the same through the field of a type
    assert_meaning(&report_, "struct Sample: field `at`: U of Fixed: marker");
}

/// The Mars Climate Orbiter at connect time: a client in N·s with a device in lbf·s, both prepared as a client has
/// them. The client refuses the resource instead of reading the number as it is.
#[test]
fn mars_climate_orbiter_at_connect_time() {
    let prepared = |src: &str| {
        let mut bundle = load_with("0.1.0", src, &ww_si_dep());
        crate::compat::tests::workspace_resolver().inline_skipped(&mut bundle);
        ww_self::generics::prepare(&mut bundle).unwrap();
        bundle
    };
    let check = |client: &str, device: &str| -> Result<(), String> {
        let (client, device) = (prepared(&api(client)), prepared(&api(device)));
        let items = |bundle: &ApiBundleOwned| match &bundle.traits[0] {
            ApiLevelLocationOwned::InLine { level, .. } => level.items.clone(),
            _ => panic!("not in line"),
        };
        for (c, d) in items(&client).iter().zip(&items(&device)) {
            crate::compat::compare_items(
                (&client, c, "client"),
                (&device, d, "device"),
                &mut Bounds::default(),
            )?;
        }
        Ok(())
    };
    let e = check(
        "Fixed<Times<Newton, Second>, One, i32>",
        "Fixed<Times<PoundForce, Second>, One, i32>",
    )
    .unwrap_err();
    assert!(e.contains("the same bytes in another scale"), "{e}");
    assert!(
        e.contains("1 on the client is 0.224809") || e.contains("1 on the device is 4.448222"),
        "{e}"
    );
    // another spelling of the same unit connects
    check(
        "Fixed<Per<Meter, Second>, Milli, i32>",
        "Fixed<MeterPerSecond, Milli, i32>",
    )
    .unwrap();
}

/// A unit of the crate's own redefined under the same name: every use means something else, and so does the type.
#[test]
fn unit_redefined_under_the_same_name() {
    let ty = "Fixed<MilliVolt, One, i32>";
    let wrong = OWN_MARKERS.replace("a -1], Pow10(-3)", "a -1], Pow10(0)");
    let report_ = report_of(&api_with(ty, &wrong), &api(ty));
    assert_meaning(
        &report_,
        "Api::set: argument `shared`: U of Fixed: MilliVolt redefined: the same bytes in another scale, 1 on the old \
         version is 1000",
    );
    assert_meaning(
        &report_,
        "unit MilliVolt redefined: the same bytes in another scale",
    );
    // a new symbol alone is not a new meaning
    let renamed = OWN_MARKERS.replace("\"mV\"", "\"mV_\"");
    assert_eq!(
        report_of(&api_with(ty, &renamed), &api(ty)).change,
        Change::Compatible
    );
}

/// A unit fixed by a physical property (STD-72): its value by convention updated (a newer edition, other digits) is
/// the same unit, listed apart; a unit that was defined becoming one by convention, or back, is another meaning.
#[test]
fn conventional_units() {
    let ty = "Fixed<OwnInHg, Milli, i32>";
    let updated = OWN_MARKERS.replace(
        "Exact(338638 / 1, pow10 -2), conventional(\"NIST SP 811\", 2008)",
        "Exact(3386389 / 1, pow10 -3), conventional(\"NIST SP 811\", 2024)",
    );
    let report_ = report_of(&api(ty), &api_with(ty, &updated));
    assert_eq!(report_.change, Change::Compatible, "{report_:#?}");
    assert!(
        report_
            .compatible
            .iter()
            .any(|c| c
                == "type OwnInHg: 1 inHg = 3386.38 in SI, conventional (NIST SP 811, 2008) -> 1 inHg = 3386.389 \
                    in SI, conventional (NIST SP 811, 2024), conventional value updated"),
        "{:#?}",
        report_.compatible
    );
    let defined = OWN_MARKERS.replace(", conventional(\"NIST SP 811\", 2008)", "");
    assert_meaning(
        &report_of(&api(ty), &api_with(ty, &defined)),
        "unit OwnInHg redefined: conventional (NIST SP 811, 2008) on the old version, defined on the new version",
    );
    // another unit by convention is another unit
    assert_meaning(
        &report(ty, "Fixed<ww_si::units::InchOfMercury60f, Milli, i32>"),
        "the same bytes in another scale",
    );
}

/// Another spelling of the same unit, or of the same unit times scale: the same value.
#[test]
fn same_value_spelled_differently_is_compatible() {
    assert_same_value(
        "Fixed<Per<Meter, Second>, Milli, i32>",
        "Fixed<MeterPerSecond, Milli, i32>",
    );
    assert_same_value(
        "Fixed<Volt, Milli, i32>",
        "Fixed<Per<Joule, Coulomb>, Pow10<-3>, i32>",
    );
}

/// The value type of a `Niched`, itself a marker, is compared by what it means too, not by its spelled name.
#[test]
fn value_type_of_a_niche_is_compared_by_meaning() {
    let niched = |v: &str| {
        format!("ww_si::exact_units::niche::Niched<{v}, ww_si::exact_units::niche::Null<0>, u32>")
    };
    let millivolts = niched("Fixed<Volt, Milli, u32>");
    assert_eq!(report(&millivolts, &millivolts).change, Change::None);
    assert_same_value(&millivolts, &niched("Fixed<Volt, Pow10<-3>, u32>"));
    assert_meaning(
        &report(&millivolts, &niched("Fixed<Volt, One, u32>")),
        "the same bytes in another scale",
    );
    assert_meaning(
        &report(&millivolts, &niched("Fixed<Second, Milli, u32>")),
        "another dimension",
    );
}

/// Unit and scale together: mV as a unit of its own, or V in steps of 10⁻³.
#[test]
fn unit_and_scale_compared_together() {
    assert_same_value("Fixed<Volt, Milli, i32>", "Fixed<MilliVolt, One, i32>");
}

/// The same dimension in another scale, or another dimension: breaking.
#[test]
fn another_scale_or_dimension_is_breaking() {
    assert_meaning(
        &report(
            "Fixed<Per<Meter, Second>, One, i32>",
            "Fixed<KmPerHour, One, i32>",
        ),
        "the same bytes in another scale, 1 on the old version is 3.6 (exactly 1·18/5) on the new version",
    );
    assert_meaning(
        &report("Fixed<Volt, Milli, i32>", "Fixed<MilliVolt, Milli, i32>"),
        "1 on the old version is 1000 (exactly 1·10³) on the new version",
    );
}

/// Kinds of one dimension (STD-68): a voltage gain is no current gain, power gain or ratio in the same bytes; a scale
/// within a kind is the same value.
#[test]
fn gains_by_kind() {
    let gain = "Fixed<Per<Volt, Volt>, Milli, i32>";
    assert_eq!(report(gain, gain).change, Change::None);
    assert_same_value(gain, "Fixed<Per<Volt, Volt>, Pow10<-3>, i32>");
    for other in [
        "Fixed<ww_si::units::Ratio, Milli, i32>",
        "Fixed<Per<ww_si::units::Ampere, ww_si::units::Ampere>, Milli, i32>",
        "Fixed<Per<ww_si::units::Watt, ww_si::units::Watt>, Milli, i32>",
    ] {
        assert_meaning(&report(gain, other), "another kind of quantity");
    }
    assert_meaning(
        &report("Fixed<ww_si::units::Ratio, Milli, i32>", gain),
        "another kind of quantity",
    );
}

/// A transimpedance V/A is no resistance, a transconductance A/V no conductance (STD-68); a plain unit of the
/// crate's own of V/A's dimension is still a transimpedance.
#[test]
fn transimpedance_is_no_resistance() {
    let transimpedance = "Fixed<Per<Volt, ww_si::units::Ampere>, One, i32>";
    assert_meaning(
        &report(transimpedance, "Fixed<ww_si::units::Ohm, One, i32>"),
        "derived vs resistance, another kind of quantity",
    );
    assert_meaning(
        &report(
            "Fixed<Per<ww_si::units::Ampere, Volt>, One, i32>",
            "Fixed<ww_si::units::Siemens, One, i32>",
        ),
        "derived vs conductance",
    );
    assert_same_value(transimpedance, "Fixed<OwnOhm, One, i32>");
}

/// A unit of the crate's own that gains a quantity of its own under its name keeps its values, listed apart; another
/// quantity under the same name is another meaning (STD-68, UNIT-8).
#[test]
fn kind_added_under_the_same_name() {
    let ty = "Fixed<OwnOhm, One, i32>";
    let own_ohm = "pub struct OwnOhm = \"Ω\", [kg 1, m 2, s -3, a -2];";
    let resistance = OWN_MARKERS.replace(
        own_ohm,
        "pub struct OwnOhm = \"Ω\", [kg 1, m 2, s -3, a -2] quantity Resistance;",
    );
    let report_ = report_of(&api(ty), &api_with(ty, &resistance));
    assert_eq!(report_.change, Change::Compatible, "{report_:#?}");
    assert!(
        report_
            .compatible
            .iter()
            .any(|c| c
                .ends_with("quantity derived -> quantity resistance, quantity of its own added")),
        "{:#?}",
        report_.compatible
    );
    let impedance = OWN_MARKERS.replace(
        own_ohm,
        "pub struct OwnOhm = \"Ω\", [kg 1, m 2, s -3, a -2] quantity Impedance;",
    );
    assert_meaning(
        &report_of(&api_with(ty, &resistance), &api_with(ty, &impedance)),
        "resistance vs impedance, another kind of quantity",
    );
}

/// One metre, two quantities of ISO 80000's tree (UNIT-8): a height read as a width, or as a plain length, is another
/// meaning; the same quantity in another scale is the same value.
#[test]
fn another_quantity_of_one_dimension() {
    let height = "Fixed<ww_si::units::Of<ww_si::quantities::Height, Meter>, Milli, u16>";
    let width = "Fixed<ww_si::units::Of<ww_si::quantities::Width, Meter>, Milli, u16>";
    assert_meaning(
        &report(height, width),
        "height vs width, another kind of quantity",
    );
    assert_meaning(
        &report(height, "Fixed<Meter, Milli, u16>"),
        "height vs derived",
    );
    assert_same_value(
        "Fixed<ww_si::units::Phase<Degree>, Centi, i32>",
        "Fixed<ww_si::units::Phase<Degree>, Pow10<-2>, i32>",
    );
}

/// Another dimension in the same bytes: breaking.
#[test]
fn another_dimension_is_breaking() {
    assert_meaning(
        &report("Fixed<Joule, One, i32>", "Fixed<Newton, One, i32>"),
        "another dimension",
    );
}

/// exact_units UNIT-9: a unit that moved to another system of units is breaking, even where the same bytes hold the
/// same field (1 G is 10⁻⁴ T under the 1948 ampere): a value crosses between systems only by a named step.
#[test]
fn another_system_is_breaking() {
    assert_meaning(
        &report(
            "Fixed<ww_si::units::Tesla, Pow10<-4>, i32>",
            "Fixed<ww_si::systems::gaussian::Gauss, One, i32>",
        ),
        "another system of units (Si vs Gaussian)",
    );
    // a ratio of lengths in each system: dimension one alike, but each a ratio of its own system's quantity
    assert_meaning(
        &report(
            "Fixed<Per<Meter, Meter>, Milli, u16>",
            "Fixed<Per<ww_si::systems::gaussian::GaussianCentimeter, ww_si::systems::gaussian::GaussianCentimeter>, Milli, u16>",
        ),
        "ratio of m vs ratio of cm, another kind of quantity",
    );
}

/// Origins of points by where they lie: the same zero under another name is compatible, another zero or a reference
/// only known at run time is breaking. How a point is shown (its symbol) doesn't matter.
#[test]
fn origins_by_meaning() {
    let point = |origin: &str| format!("Point<{origin}, Fixed<Kelvin, Centi, i16>>");
    assert_same_value(&point("Celsius"), &point("OwnCelsius"));
    assert_meaning(
        &report(&point("Celsius"), &point("BoardTemp")),
        "O of Point: origin origins::Celsius on the old version, BoardTemp on the new version: another zero (273.15 K vs \
         298.15 K), the new version would read the points as other positions",
    );
    assert_meaning(
        &report(&point("Celsius"), &point("ww_si::origins::AbsoluteZero")),
        "another zero",
    );
}

/// An origin against another reference, or a point in another step: breaking.
#[test]
fn origins_reference_and_step() {
    let point = |origin: &str| format!("Point<{origin}, Fixed<Kelvin, Centi, i16>>");
    assert_meaning(
        &report(
            "Point<ww_si::origins::Vacuum, Fixed<ww_si::units::Pascal, One, i32>>",
            "Point<ww_si::origins::Gauge, Fixed<ww_si::units::Pascal, One, i32>>",
        ),
        "another reference (the unit's zero vs ambient pressure (exact_units::AmbientPressure): the zero of \
         ambient pressure is known only at run time)",
    );
    // STD-108: two time scales, the reason says what a conversion would need
    assert_meaning(
        &report(
            "Point<ww_si::origins::UnixEpoch, Fixed<Second, Milli, u64>>",
            "Point<ww_si::origins::TaiEpoch1958, Fixed<Second, Milli, u64>>",
        ),
        "POSIX time and TAI count seconds differently: only through a leap-second table at run time",
    );
    assert_meaning(
        &report(
            "Point<ww_si::origins::GpsEpoch, Fixed<Second, Milli, u64>>",
            "Point<ww_si::origins::DeviceBoot, Fixed<Second, Milli, u64>>",
        ),
        "device monotonic clock is one clock's own: only through a clock sync",
    );
    // an origin and a temperature in another step: the step is the Fixed's, compared as a scale
    assert_meaning(
        &report(
            &point("Celsius"),
            "Point<Celsius, Fixed<Kelvin, Milli, i16>>",
        ),
        "P of Fixed: marker prefix::Centi on the old version, prefix::Milli",
    );
}

/// Angles: the same turn in degrees and in radians is the same origin (zero, period of one turn), so only the number's
/// own unit decides; an angle that wraps and a plain one are different things.
#[test]
fn angles_by_meaning() {
    assert_same_value(
        "Point<Angle<Degree>, Fixed<Degree, Centi, u16>>",
        "Point<Angle<Radian>, Fixed<Degree, Centi, u16>>",
    );
    assert_meaning(
        &report(
            "Point<Angle<Degree>, Fixed<Degree, Centi, u16>>",
            "Point<Celsius, Fixed<Degree, Centi, u16>>",
        ),
        "another dimension",
    );
}

/// `Wrapping` and `Saturating` (STD-63) in the place of a bound: a wrapping number on one side only is breaking,
/// saturating is the same values with the same meaning as unbounded. A plain number can become either.
#[test]
fn wrapping_and_saturating() {
    let fixed = |b: &str| format!("Fixed<Radian, Pow10<-4>, u16, {b}>");
    assert_meaning(
        &report(&fixed("ww_si::Unbounded"), &fixed("Wrapping")),
        "B of Fixed: Unbounded on the old version, Wrapping on the new version: a wrapping number is a position \
         modulo its storage",
    );
    let r = report(&fixed("ww_si::Unbounded"), &fixed("Saturating"));
    assert_eq!(r.change, Change::Compatible, "{r:#?}");
    for b in ["Wrapping", "Saturating"] {
        assert_eq!(report("u16", &fixed(b)).change, Change::Compatible, "{b}");
    }
}

/// A bound to `Saturating` is a bound widened.
#[test]
fn bound_to_saturating_is_widened() {
    let fixed = |b: &str| format!("Fixed<Radian, Pow10<-4>, u16, {b}>");
    let report_ = report(&fixed("ww_si::Range<0, 100>"), &fixed("Saturating"));
    assert_eq!(report_.change, Change::Breaking, "{report_:#?}");
}

/// `MaybeNan` (NUM-19): every other bound refuses NaN, `Unbounded` included, so a float that may be NaN on one side
/// only is a bound narrowed for the side that refuses; a plain float may be NaN too.
#[test]
fn maybe_nan_is_one_value_more() {
    let fixed = |b: &str| format!("Fixed<Volt, Milli, f32, {b}>");
    for (old, new) in [
        (fixed("ww_si::Unbounded"), fixed("MaybeNan")),
        (fixed("MaybeNan"), fixed("ww_si::Unbounded")),
        ("f32".to_string(), fixed("ww_si::Unbounded")),
    ] {
        let r = report(&old, &new);
        assert_eq!(r.change, Change::Breaking, "{old} -> {new}: {r:#?}");
        assert!(format!("{r:#?}").contains("NaN"), "{old} -> {new}: {r:#?}");
    }
    let r = report("f32", &fixed("MaybeNan"));
    assert_eq!(r.change, Change::Compatible, "{r:#?}");
    let r = report(&fixed("MaybeNan"), &fixed("MaybeNan"));
    assert_eq!(r.change, Change::None, "{r:#?}");
}

/// `Finite` (NUM-20, STD-104): never ±∞ nor NaN, so a reader that turns `Finite` refuses what an `Unbounded` writer
/// may send; a float range's ends are finite.
#[test]
fn finite_is_two_values_fewer() {
    let fixed = |b: &str| format!("Fixed<Volt, Milli, f32, {b}>");
    for (old, new) in [
        (fixed("ww_si::Unbounded"), fixed("Finite")),
        (fixed("Finite"), fixed("MaybeNan")),
        ("f32".to_string(), fixed("Finite")),
    ] {
        let r = report(&old, &new);
        assert_eq!(r.change, Change::Breaking, "{old} -> {new}: {r:#?}");
        assert!(
            format!("{r:#?}").contains("Finite"),
            "{old} -> {new}: {r:#?}"
        );
    }
    let r = report(&fixed("Finite"), &fixed("Finite"));
    assert_eq!(r.change, Change::None, "{r:#?}");
}
