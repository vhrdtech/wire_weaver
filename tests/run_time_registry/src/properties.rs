//! Properties and methods of a registry that is the whole device.

use core::ops::RangeInclusive;

use exact_units::prefix::{Centi, Milli};
use exact_units::units::{Ratio, Second, Volt};
use exact_units::{Fixed, Range};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::BufWriter;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver_client::Error;
use wire_weaver_client::ww_numeric::NumericValue;
use wire_weaver_client::ww_self::{ApiBundleOwned, ValueOwned};
use ww_client_server::RequestKindOwned;
use ww_registry::{
    Cell, Celsius, ChoiceDef, CommonError, Limits, Refusal, SetupError, SetupErrorKind, Shape,
    Source, Text, Trigger, Value, choice,
};

use crate::device::{Bench, refusal, registry, storage, value_type, write_of};

choice! {
    /// What the oven does.
    pub enum Mode { Off, Heat, Hold }
}

/// Every type of value goes there and back, with its unit, names and docs, and nothing known beforehand.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn values_of_every_type_are_read_and_written() {
    static SETPOINT: Cell<Celsius> = Cell::new(20.0);
    static LED: Cell<bool> = Cell::new(false);
    static MODE: Cell<Mode> = Cell::new(Mode::Off);
    static NAME: Cell<Text<16>> = Cell::new(Text::new());
    static SUPPLY: Cell<Fixed<Volt, Milli, u16>> = Cell::new(3300);
    static DUTY: Cell<Fixed<Ratio, Centi, u8, Range<0, 100>>> = Cell::new(5);
    static COUNT: Cell<u64> = Cell::new(1 << 40);
    static GAIN: Cell<f32> = Cell::new(1.5);

    let mut app = registry("oven");
    app.version(1, 2, 3).doc("A test oven.");
    app.property("setpoint", &SETPOINT)
        .range(0.0..=100.0)
        .doc("Target.");
    app.property("led", &LED);
    app.property("mode", &MODE);
    app.property("name", &NAME);
    app.property("supply", &SUPPLY).read_only();
    app.property("duty", &DUTY);
    app.property("count", &COUNT);
    app.property("gain", &GAIN).range(0.5..=2.25);
    assert_eq!(app.error(), None);
    let bench = Bench::start("values", app.freeze()).await;

    let info = bench.cmd().device_api_info();
    assert_eq!(format!("{:?}", info.user_api_version), "oven@1.2.3");
    let bundle = bench.root().bundle().clone();
    assert_eq!(bundle.root.docs, ["A test oven."]);
    let names: Vec<_> = bundle
        .root
        .items
        .iter()
        .map(|item| item.ident.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "setpoint", "led", "mode", "name", "supply", "duty", "count", "gain"
        ]
    );
    let setpoint = bench.root().child("setpoint").unwrap();
    assert_eq!(setpoint.item().unwrap().docs, ["Target."]);

    for (name, before, text, after) in [
        (
            "setpoint",
            "20 °C",
            "Point { coord: q!(21.5 K) }",
            "21.5 °C",
        ),
        ("led", "Bool(false)", "true", "Bool(true)"),
        ("name", "String(\"\")", "\"kiln\"", "String(\"kiln\")"),
        ("duty", "5 %", "q!(100 %)", "100 %"),
        (
            "count",
            "Numeric(U64(1099511627776))",
            "7",
            "Numeric(U64(7))",
        ),
        ("gain", "1.5", "q!(2.25)", "2.25"),
    ] {
        assert_eq!(bench.read(name).await, before, "{name}");
        bench.write(name, text).await.expect("a value in its range");
        assert_eq!(bench.read(name).await, after, "{name}");
    }
    bench.write("mode", "Mode::Hold").await.expect("a mode");
    assert_eq!(MODE.get(), Mode::Hold);
    assert_eq!((SETPOINT.get(), LED.get(), DUTY.get()), (21.5, true, 100));
    assert_eq!(NAME.get().as_str(), "kiln");
    // what the firmware sets, clients see
    SUPPLY.set(3297);
    assert_eq!(bench.read("supply").await, "3297 mV");
}

/// A value outside its range is refused by the client before it sends, and by the device when one sends it anyway;
/// the cell keeps its value.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_value_outside_its_range_is_refused_on_both_sides() {
    static SETPOINT: Cell<Celsius> = Cell::new(20.0);
    static LEVEL: Cell<i8> = Cell::new(0);
    static DUTY: Cell<Fixed<Ratio, Centi, u8, Range<0, 100>>> = Cell::new(5);
    static SEALED: Cell<u8> = Cell::new(1);

    let mut app = registry("oven");
    app.property("setpoint", &SETPOINT).range(0.0..=100.0);
    app.property("level", &LEVEL).range(-5..=5);
    app.property("duty", &DUTY).range(10..=90);
    app.property("sealed", &SEALED).read_only();
    let bench = Bench::start("ranges", app.freeze()).await;

    for (name, text) in [
        ("setpoint", "Point { coord: q!(100.5 K) }"),
        ("level", "q!(6)"),
        ("duty", "q!(91 %)"),
    ] {
        let property = bench.root().child(name).unwrap();
        let error =
            wire_weaver_client::expr::parse_value(text, value_type(&property), property.bundle())
                .expect_err("outside the range");
        assert!(format!("{error:?}").contains("is out of"), "{error:?}");
    }
    let refused = "PropertyDesFailed";
    for value in [100.5f32, -0.5, f32::NAN, f32::INFINITY] {
        assert_eq!(
            refusal(bench.cmd(), 0, write_of(value)).await,
            refused,
            "{value}"
        );
    }
    for value in [-6i8, 6, i8::MIN] {
        assert_eq!(
            refusal(bench.cmd(), 1, write_of(value)).await,
            refused,
            "{value}"
        );
    }
    for value in [9u8, 91, 255] {
        assert_eq!(
            refusal(bench.cmd(), 2, write_of(value)).await,
            refused,
            "{value}"
        );
    }
    let cut_off = RequestKindOwned::Write {
        data: TailBytesOwned(vec![]),
    };
    assert_eq!(refusal(bench.cmd(), 0, cut_off).await, refused);
    let sealed = "OperationNotSupported";
    assert_eq!(refusal(bench.cmd(), 3, write_of(2u8)).await, sealed);
    assert_eq!(
        refusal(bench.cmd(), 9, RequestKindOwned::Read).await,
        "BadPath"
    );
    assert_eq!(
        (SETPOINT.get(), LEVEL.get(), DUTY.get(), SEALED.get()),
        (20.0, 0, 5, 1)
    );
}

/// Methods take arguments, return values and refuse with a common error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn methods_are_called() {
    static SETPOINT: Cell<Celsius> = Cell::new(20.0);
    static HOME: Trigger = Trigger::new();
    static GREETING: Cell<Text<32>> = Cell::new(Text::new());

    fn greet(name: Text<8>, times: u8, loud: bool, mode: Mode) -> bool {
        let mut text = Text::new();
        for _ in 0..times {
            text.push_str(name.as_str()).expect("a short greeting");
        }
        GREETING.set(text);
        loud && mode == Mode::Heat
    }
    fn half(of: Celsius) -> Result<Celsius, CommonError<'static>> {
        match of.raw() {
            x if x < 0.0 => Err(CommonError::Busy),
            x => <Celsius as Value>::from_raw(x / 2.0).ok_or(CommonError::Busy),
        }
    }

    let mut app = registry("oven");
    app.method("reset", || SETPOINT.set(20.0))
        .doc("Back to 20 °C.");
    app.trigger("home", &HOME);
    app.method("add", |a: u8, b: u8| u16::from(a) + u16::from(b))
        .arguments(&["a", "b"]);
    app.method("greet", greet);
    app.method("half", half);
    assert_eq!(app.error(), None);
    let bench = Bench::start("methods", app.freeze()).await;

    SETPOINT.set(80.0);
    assert_eq!(bench.call("reset", &[]).await.unwrap(), None);
    assert_eq!(SETPOINT.get(), 20.0);

    assert!(!HOME.take());
    bench.call("home", &[]).await.unwrap();
    assert!(HOME.take());
    assert!(!HOME.take());

    let sum = bench.call("add", &["200", "100"]).await.unwrap();
    assert_eq!(sum, Some(ValueOwned::Numeric(NumericValue::U16(300))));
    let arguments = ["\"ab\"", "3", "true", "Mode::Heat"];
    let greeted = bench.call("greet", &arguments).await.unwrap();
    assert_eq!(greeted, Some(ValueOwned::Bool(true)));
    assert_eq!(GREETING.get().as_str(), "ababab");

    let halved = bench
        .call("half", &["Point { coord: q!(50 K) }"])
        .await
        .unwrap();
    assert!(format!("{halved:?}").contains("25.0"), "{halved:?}");
    let refused = bench.call("half", &["Point { coord: q!(-1 K) }"]).await;
    assert!(
        matches!(&refused, Err(Error::Common(c)) if *c.common() == wire_weaver::ww_api::ww_error::CommonErrorOwned::Busy),
        "{refused:?}"
    );
    // a call cut off runs nothing
    let short = RequestKindOwned::Call {
        args: TailBytesOwned(vec![]),
    };
    assert_eq!(refusal(bench.cmd(), 2, short).await, "ArgsDesFailed");
}

/// After a mistake the device serves its text alone, also when even the model didn't fit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mistake_is_all_a_client_sees() {
    static A: Cell<u8> = Cell::new(0);
    let mut twice = registry("oven");
    twice.property("temp", &A);
    twice.property("temp", &A).range(RangeInclusive::new(5, 1));
    let mut long = ww_registry::Registry::new(storage::<4, 256>(), "kiln");
    long.property("power", &A)
        .range(1..=5)
        .doc("A doc that takes more bytes than the storage has left for it.");

    for (name, app, text) in [
        ("twice", twice, "two items are named `temp`"),
        (
            "long",
            long,
            "the storage of `kiln` has too few bytes for its model: make it larger",
        ),
    ] {
        let app = app.freeze();
        assert_eq!(app.error().expect("a mistake").to_string(), text);
        let bench = Bench::start(name, app).await;
        assert_eq!(bench.root().children().len(), 1);
        assert_eq!(bench.read("setup_error").await, format!("String({text:?})"));
    }
}

/// Each mistake is found where it is made, and the first one stays.
#[test]
fn every_mistake_names_its_item() {
    static A: Cell<u8> = Cell::new(0);
    static X: Cell<f32> = Cell::new(0.0);
    static WIDE: Cell<u64> = Cell::new(0);
    static DUTY: Cell<Fixed<Ratio, Centi, u8, Range<0, 100>>> = Cell::new(5);
    type Make = fn(&mut ww_registry::Registry);
    let cases: [(Make, SetupErrorKind, &str); 14] = [
        (
            |r| _ = r.property("Temp", &A),
            SetupErrorKind::BadName,
            "Temp",
        ),
        (|r| _ = r.property("", &A), SetupErrorKind::BadName, ""),
        (|r| _ = r.property("é", &A), SetupErrorKind::BadName, "é"),
        (
            |r| _ = r.property("a", &A).range(RangeInclusive::new(2, 1)),
            SetupErrorKind::BadRange,
            "a",
        ),
        (
            |r| _ = r.property("x", &X).range(0.0..=1e-12),
            SetupErrorKind::BadRange,
            "x",
        ),
        (
            |r| _ = r.property("x", &X).range(0.0..=f32::NAN),
            SetupErrorKind::BadRange,
            "x",
        ),
        (
            |r| _ = r.property("w", &WIDE).range(0..=u64::MAX),
            SetupErrorKind::BadRange,
            "w",
        ),
        (
            |r| _ = r.property("d", &DUTY).range(0..=101),
            SetupErrorKind::BadRange,
            "d",
        ),
        (
            |r| _ = r.method("m", |_: u8| {}).arguments(&[]),
            SetupErrorKind::BadArguments,
            "m",
        ),
        (
            |r| _ = r.method("m", |_: u8| {}).arguments(&["a", "b"]),
            SetupErrorKind::BadArguments,
            "m",
        ),
        (
            |r| _ = r.method("m", |_: u8, _: u8| {}).arguments(&["a", "a"]),
            SetupErrorKind::BadArguments,
            "m",
        ),
        (
            |r| {
                for name in ["a", "b", "c", "d", "e"] {
                    r.property(name, &A);
                }
            },
            SetupErrorKind::TableFull,
            "e",
        ),
        (
            |r| _ = r.method("m", |_: Text<30>, _: Text<30>| {}),
            SetupErrorKind::CallTooLong,
            "m",
        ),
        (
            |r| _ = r.method("m", || Text::<61>::new()),
            SetupErrorKind::CallTooLong,
            "m",
        ),
    ];
    for (make, kind, item) in cases {
        let mut app = ww_registry::Registry::new(storage::<4, 1024>(), "oven");
        make(&mut app);
        let error = Some(SetupError { kind, item });
        assert_eq!(app.error(), error);
        app.property("Another Mistake", &A);
        assert_eq!(app.freeze().error(), error);
    }
    let mut fits = ww_registry::Registry::new(storage::<4, 1024>(), "oven");
    fits.method("a", |_: Text<60>| Text::<60>::new());
    fits.method_in_interrupt("b", |_: Text<90>| {});
    assert_eq!(fits.error(), None);
    let nameless = ww_registry::Registry::new(storage::<4, 256>(), "My Oven").freeze();
    assert_eq!(nameless.error().map(|e| e.item), Some("My Oven"));
    assert!(
        nameless.introspection().len() > 32,
        "the error itself is served"
    );
}

/// The text of every mistake is served from the shortest storage, whatever the length of the name.
#[test]
fn the_shortest_storage_tells_a_mistake() {
    let name = "a_name_as_long_as_a_name_can_be_";
    assert_eq!(name.len(), ww_registry::NAME_LEN_MAX);
    static A: Cell<bool> = Cell::new(false);
    let mut app = ww_registry::Registry::new(storage::<1, 256>(), name);
    app.property(name, &A).doc("Said twice.");
    app.property(name, &A);
    let app = app.freeze();
    let error = app.error().expect("a mistake");
    assert_eq!(error.kind, SetupErrorKind::DuplicateName);
    let bundle = ApiBundleOwned::from_ww_bytes_owned(app.introspection()).expect("a model");
    assert_eq!(bundle.root.items[0].ident, "setup_error");
}

/// More types than the model's tables hold are a mistake found at the end.
#[test]
fn too_many_types_are_a_mistake() {
    const NAMES: [&str; ww_registry::TYPES_MAX + 1] = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r",
        "s", "t", "u", "v", "w", "x", "y", "z", "a1", "b1", "c1", "d1", "e1", "f1", "g1",
    ];
    for count in [ww_registry::TYPES_MAX, ww_registry::TYPES_MAX + 1] {
        let mut app = ww_registry::Registry::new(storage::<40, 8192>(), "oven");
        for name in &NAMES[..count] {
            let variants = &["Off"];
            let choice = Choice(Box::leak(Box::new(ChoiceDef { name, variants })));
            app.source(name, Box::leak(Box::new(choice)));
        }
        let too_many = count > ww_registry::TYPES_MAX;
        let kind = app.freeze().error().map(|e| e.kind);
        assert_eq!(kind, too_many.then_some(SetupErrorKind::TooManyTypes));
    }
}

/// A source whose enum is made for the test.
struct Choice(&'static ChoiceDef);

impl Source for Choice {
    fn shape(&self) -> Shape {
        Shape::Choice(self.0)
    }
    fn limits(&self) -> Limits {
        Limits::None
    }
    fn read(&self, _: &mut BufWriter<'_>) -> Result<(), Refusal> {
        Err(Refusal::TooLong)
    }
    fn write(&self, _: &[u8], _: &Limits) -> Result<(), Refusal> {
        Err(Refusal::Undecodable)
    }
    fn revision(&self) -> u16 {
        0
    }
}

/// The definitions of a quantity are those the macros write for the same type: every host tool that knows one knows
/// the other.
#[test]
fn definitions_are_those_of_a_trait() {
    static DUTY: Cell<Fixed<Ratio, Centi, u8, Range<0, 100>>> = Cell::new(0);
    static RUN_TIME: Cell<Fixed<Second, Milli, u16>> = Cell::new(0);
    static START: Cell<bool> = Cell::new(false);
    let mut app = registry("mount_model_api");
    app.property("duty", &DUTY).doc("Duty cycle of the motors.");
    app.property("run_time", &RUN_TIME).read_only();
    app.property("start", &START);
    let app = app.freeze();
    let built = ApiBundleOwned::from_ww_bytes_owned(app.introspection()).expect("decodes");
    let mut declared =
        ApiBundleOwned::from_ww_bytes_owned(&mount_model_api::SETTINGS_BUNDLE).expect("decodes");
    wire_weaver_client::ww_self::signature::drop_docs(&mut declared);

    let printed = |bundle: &ApiBundleOwned| -> Vec<(String, String)> {
        // where a definition stands, its crate and its place in the list, is the bundle's own affair
        bundle
            .types
            .iter()
            .map(|ty| without_indices(format!("{ty:?}")))
            .collect()
    };
    let (built, declared) = (printed(&built), printed(&declared));
    assert!(!built.is_empty());
    for (name, definition) in &built {
        let same = declared.iter().find(|(other, _)| other == name);
        assert_eq!(same.map(|(_, d)| d), Some(definition), "{name}");
    }
}

/// The name of a definition and its text without the indices.
fn without_indices(text: String) -> (String, String) {
    let name = text
        .split("ident: \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next());
    let name = name.expect("a named definition").to_string();
    let mut parts = text.split("idx: UNib32(");
    let mut free = parts.next().unwrap_or_default().to_string();
    for part in parts {
        free.push_str("idx: UNib32(");
        free.push_str(part.trim_start_matches(|c: char| c.is_ascii_digit()));
    }
    (name, free)
}
