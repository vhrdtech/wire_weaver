//! `ww api trait` prints the crate an API came from (SRV-128): walked again, the printed source gives the same model.
//!
//! One test per API root of `tests/*_api` and `examples/*_api`. [LEFT_OUT] names those without one, and
//! `every_api_crate_has_a_test` fails for a new root in neither.
//!
//! rustc compiles three printed crates (`printed_crates_compile`). Not covered here: whether it takes the others, and
//! what the model leaves out (the value of a field's `#[default]`, derives, `#[cfg]`s, a trait's module).

use std::{
    fmt::Debug,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use shrink_wrap::DeserializeShrinkWrapOwned;
use toml_edit::{Array, DocumentMut, InlineTable, Item, Value};
use wire_weaver_cli::cmd::api::trait_print::{self, Dependency, PrintedCrate};
use wire_weaver_client::ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiLevelLocationOwned, ApiLevelOwned, TypeLocationOwned,
    order::canonical_order,
};
use ww_registry::{Cell, Celsius, Registry, Storage, choice};
use ww_si::{Fixed, Range, prefix::One};
use ww_snapshots::cargo::CargoSources;

/// API roots without a test, and why.
const LEFT_OUT: &[(&str, &str, &str)] = &[(
    "tests/thermo_api",
    "wire_v1::Thermo",
    "a retired line, whose module is behind a feature that is off",
)];

/// One test for each `name: "directory", "root";`, and [CASES] with all of them.
macro_rules! round_trips {
    ($($name:ident: $dir:literal, $root:literal;)+) => {
        const CASES: &[(&str, &str)] = &[$(($dir, $root)),+];

        $(
            #[test]
            fn $name() {
                round_trip(stringify!($name), $dir, $root);
            }
        )+
    };
}

round_trips! {
    bench_supply: "examples/bench_supply_api", "BenchSupply";
    blinky: "examples/blinky_api", "BlinkyApi";
    boot: "examples/boot_api", "Images";
    capture: "examples/capture_api", "Capture";
    console: "examples/console_api", "Console";
    dissector: "examples/dissector_api", "Dissector";
    door_lock: "examples/door_lock_api", "DoorLockApi";
    foc_observe: "examples/foc_observe_api", "Foc";
    job_queue: "examples/job_queue_api", "JobQueueApi";
    media_box: "examples/media_box_api", "MediaBox";
    media_hub: "examples/media_hub_api", "Hub";
    motor_demo: "examples/motor_demo_api", "MotorDemo";
    power_stage: "examples/power_stage_api", "PowerStage";
    settings: "examples/settings_api", "SettingsDemo";
    shared_bench: "examples/shared_bench_api", "Fixture";
    thermometer: "examples/thermometer_api", "Thermo";
    wasm_module: "examples/wasm_module_api", "Calc";
    wasm_slot: "examples/wasm_slot_api", "WasmSlot";
    alias_paths: "tests/alias_paths_api", "SessionsApi";
    args_evolution: "tests/args_evolution_api", "ArgsEvolution";
    arming: "tests/arming_api", "Machine";
    array_vec: "tests/array_vec_api", "ArrayVecs";
    board_peers: "tests/board_peers_api", "Node";
    bounded: "tests/bounded_api", "Bounded";
    can_schedule_tools_scheduled_node: "tests/can_schedule_tools_api", "ScheduledNode";
    can_schedule_tools_plain_node: "tests/can_schedule_tools_api", "PlainNode";
    cfg_variants: "tests/cfg_variants_api", "CfgVariants";
    cfg_variants_narrow: "tests/cfg_variants_narrow_api", "CfgVariants";
    chorus_bus: "tests/chorus_bus_api", "Robot";
    chorus_node_joint_board_joint_board: "tests/chorus_node_api", "joint_board::JointBoard";
    chorus_node_torso_torso: "tests/chorus_node_api", "torso::Torso";
    client_docs: "tests/client_docs_api", "RootApi";
    client_routes: "tests/client_routes_api", "Routes";
    common_detail: "tests/common_detail_api", "Board";
    common_error: "tests/common_error_api", "CommonErrors";
    connection_memory: "tests/connection_memory_api", "Store";
    consts: "tests/consts_api", "ConstsTest";
    counted_stream: "tests/counted_stream_api", "CountedStreamBench";
    credit_sink: "tests/credit_sink_api", "CreditSinks";
    cross_version: "tests/cross_version_api", "CrossVersion";
    cross_version_old: "tests/cross_version_old_api", "CrossVersion";
    customary: "tests/customary_api", "SmallForces";
    dev_dep_alias: "tests/dev_dep_alias_api", "Clock";
    dispatch_golden: "tests/dispatch_golden_api", "DispatchGoldenTest";
    dynamic: "tests/dynamic_api", "Dynamic";
    embedded_client: "tests/embedded_client_api", "Board";
    encoded_converter: "tests/encoded_api", "Converter";
    encoded_board: "tests/encoded_api", "Board";
    flash_budget_floor: "tests/flash_budget_api", "Floor";
    flash_budget_base_only: "tests/flash_budget_api", "BaseOnly";
    flash_budget_calls8: "tests/flash_budget_api", "Calls8";
    flash_budget_calls16: "tests/flash_budget_api", "Calls16";
    flash_budget_calls_args8: "tests/flash_budget_api", "CallsArgs8";
    flash_budget_calls_args16: "tests/flash_budget_api", "CallsArgs16";
    flash_budget_props8: "tests/flash_budget_api", "Props8";
    flash_budget_props16: "tests/flash_budget_api", "Props16";
    flash_budget_staged8: "tests/flash_budget_api", "Staged8";
    flash_budget_staged16: "tests/flash_budget_api", "Staged16";
    flash_budget_streams8: "tests/flash_budget_api", "Streams8";
    flash_budget_streams16: "tests/flash_budget_api", "Streams16";
    flash_budget_typed8: "tests/flash_budget_api", "Typed8";
    flash_budget_typed16: "tests/flash_budget_api", "Typed16";
    flash_budget_max_len_bounds8: "tests/flash_budget_api", "MaxLenBounds8";
    flash_budget_max_len_bounds16: "tests/flash_budget_api", "MaxLenBounds16";
    flash_budget_globals8: "tests/flash_budget_api", "Globals8";
    flash_budget_globals16: "tests/flash_budget_api", "Globals16";
    flash_budget_observed4: "tests/flash_budget_api", "Observed4";
    flash_budget_batched4: "tests/flash_budget_api", "Batched4";
    flash_budget_arrayed: "tests/flash_budget_api", "Arrayed";
    flash_budget_keyed: "tests/flash_budget_api", "Keyed";
    flash_budget_capable: "tests/flash_budget_api", "Capable";
    flash_budget_refuse_text: "tests/flash_budget_api", "RefuseText";
    flash_budget_refuse_typed: "tests/flash_budget_api", "RefuseTyped";
    flash_budget_outputs1: "tests/flash_budget_api", "Outputs1";
    flash_budget_outputs5: "tests/flash_budget_api", "Outputs5";
    flash_budget_held1: "tests/flash_budget_api", "Held1";
    flash_budget_held5: "tests/flash_budget_api", "Held5";
    flash_budget_board3: "tests/flash_budget_api", "Board3";
    flash_budget_held_board3: "tests/flash_budget_api", "HeldBoard3";
    flash_budget_armed_board3: "tests/flash_budget_api", "ArmedBoard3";
    follow_reboot: "tests/follow_reboot_api", "FollowRebootApp";
    generics: "tests/generics_api", "Generics";
    global_paths: "tests/global_paths_api", "PathBenchDevice";
    hold_pytest_device: "tests/hold_pytest_device_api", "Bench";
    host_server: "tests/host_server_api", "HostServer";
    hub_hub_test: "tests/hub_api", "HubTest";
    hub_clocked_test: "tests/hub_api", "ClockedTest";
    hub_pytest_device: "tests/hub_pytest_device_api", "PytestDevice";
    hub_reconnect: "tests/hub_reconnect_api", "HubReconnect";
    introspect_compressed: "tests/introspect_compressed_api", "IntrospectCompressed";
    io_timebase: "tests/io_timebase_api", "IoTimebaseTest";
    keep_trying: "tests/keep_trying_api", "Counter";
    keyed: "tests/keyed_api", "Dissector";
    large_messages: "tests/large_messages_api", "Archive";
    lifecycle_bench: "tests/lifecycle_api", "Bench";
    lifecycle_machine: "tests/lifecycle_api", "Machine";
    lifecycle_rack: "tests/lifecycle_api", "Rack";
    lifecycle_shutter: "tests/lifecycle_api", "Shutter";
    local_socket: "tests/local_socket_api", "ScopeApi";
    methods: "tests/methods_api", "Methods";
    module_paths: "tests/module_paths_api", "ModulePaths";
    mount_backend: "tests/mount_backend_api", "Hub";
    mount_backend_desk: "tests/mount_backend_api", "Desk";
    mount_model: "tests/mount_model_api", "Settings";
    mounts: "tests/mounts_api", "Tv";
    multi_req: "tests/multi_req_api", "MultiReq";
    multi_root_wire_v1_thermo: "tests/multi_root_api", "wire_v1::Thermo";
    multi_root_wire_v2_thermo: "tests/multi_root_api", "wire_v2::Thermo";
    observe: "tests/observe_api", "Observe";
    observe_arrays: "tests/observe_arrays_api", "Arrays";
    observe_batched: "tests/observe_batched_api", "ObserveBatched";
    observe_gained_gained_bench: "tests/observe_gained_api", "gained::Bench";
    observe_gained_none_bench: "tests/observe_gained_api", "none::Bench";
    observe_gained_some_bench: "tests/observe_gained_api", "some::Bench";
    own_tests: "tests/own_tests_api", "OwnTests";
    properties: "tests/properties_api", "Properties";
    quantities: "tests/quantities_api", "Quantities";
    reconnect_design_after: "tests/reconnect_design_api", "after::Design";
    reconnect_design_before: "tests/reconnect_design_api", "before::Design";
    reconnect_revision_added: "tests/reconnect_revision_added_api", "Revision";
    reconnect_revision: "tests/reconnect_revision_api", "Revision";
    reconnect_revision_changed: "tests/reconnect_revision_changed_api", "Revision";
    recursive: "tests/recursive_api", "Recursive";
    series: "tests/series_api", "Sequences";
    serve_trait: "tests/serve_trait_api", "ServeTrait";
    serve_trait_feed_flood_flood_api: "tests/serve_trait_feed_api", "flood::FloodApi";
    serve_trait_feed_feed_api: "tests/serve_trait_feed_api", "FeedApi";
    serve_trait_levels: "tests/serve_trait_levels_api", "PlantApi";
    settings_evolution: "tests/settings_evolution_api", "Panel";
    shared_handlers: "tests/shared_handlers_api", "SharedHandlers";
    shared_sub_level_wire_v1_thermo: "tests/shared_sub_level_api", "wire_v1::Thermo";
    shared_sub_level_wire_v2_thermo: "tests/shared_sub_level_api", "wire_v2::Thermo";
    short_name: "tests/short_name_api", "Portwright";
    skipped_root: "tests/skipped_root_api", "SkippedRoot";
    source_bundle_mount: "tests/source_bundle_mount_api", "Robot";
    staged: "tests/staged_api", "Staged";
    standalone: "tests/standalone_api", "Standalone";
    streams: "tests/streams_api", "Streams";
    streams_batched_streams_batched: "tests/streams_batched_api", "StreamsBatched";
    streams_batched_batched_board: "tests/streams_batched_api", "BatchedBoard";
    streams_borrowed_error_borrowed_error: "tests/streams_borrowed_error_api", "BorrowedError";
    streams_borrowed_error_borrowed_error_reliable: "tests/streams_borrowed_error_api", "BorrowedErrorReliable";
    streams_reliable: "tests/streams_reliable_api", "StreamsReliable";
    thermo_wire_v2_thermo: "tests/thermo_api", "wire_v2::Thermo";
    thermo_wire_v3_thermo: "tests/thermo_api", "wire_v3::Thermo";
    toml_settings: "tests/toml_settings_api", "SettingsTest";
    totals: "tests/totals_api", "Pointer";
    track: "tests/track_api", "Track";
    traits_traits: "tests/traits_api", "Traits";
    traits_board: "tests/traits_api", "Board";
    tx_waits: "tests/tx_waits_api", "CanNode";
    wire_line: "tests/wire_line_api", "WireLine";
    wire_line_old: "tests/wire_line_old_api", "WireLine";
}

fn repository() -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    dir.canonicalize().expect("the crate is in a repository")
}

/// The model of `dir`'s root is the model of the crate printed from it.
fn round_trip(test: &str, dir: &str, root: &str) {
    let source = repository().join(dir);
    let load = |path: &Path, root: &str| wire_weaver_core::load(path, Some(root.to_owned()), true);
    let bundle = load(&source, root).unwrap_or_else(|e| panic!("walking {dir}: {e:#}"));
    let printed = trait_print::print(&bundle).unwrap_or_else(|e| panic!("printing {dir}: {e:#}"));
    let again = walk(test, &printed, Some(&source), &bundle.root.trait_name);
    assert_same(bundle, again, &printed);
}

/// The model of the printed crate, written into the repository's target directory for the walk: the walker finds the
/// `Cargo.lock` that pins the Git dependencies above it.
fn walk(test: &str, printed: &PrintedCrate, source: Option<&Path>, root: &str) -> ApiBundleOwned {
    let dir = repository()
        .join("target/ww_trait_print")
        .join(format!("{test}-{}", std::process::id()));
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("Cargo.toml"), local_manifest(printed, source)).unwrap();
    fs::write(dir.join("src/lib.rs"), &printed.lib_rs).unwrap();
    let bundle = wire_weaver_core::load(&dir, Some(root.to_owned()), true);
    fs::remove_dir_all(&dir).unwrap();
    bundle.unwrap_or_else(|e| panic!("walking the printed crate: {e:#}\n{}", printed.lib_rs))
}

/// An API crate `name` with the source `lib_rs`, which is this test's own.
fn fixture(name: &str, lib_rs: &str) -> PrintedCrate {
    let dependency = |name: &str, features: &[&'static str]| Dependency {
        name: name.to_owned(),
        version: None,
        git: Some("https://github.com/vhrdtech"),
        features: features.to_vec(),
    };
    PrintedCrate {
        name: name.to_owned(),
        manifest: format!(
            "[package]\nname = {name:?}\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n\
             [package.metadata.wire_weaver]\nwire = \"w0.1\"\n\n\
             [features]\ndefault = [\"std\"]\nstd = [\"ww_api/std\", \"ww_si/std\"]\n\n[dependencies]\n"
        ),
        lib_rs: lib_rs.to_owned(),
        dependencies: vec![
            dependency("ww_api", &[]),
            dependency("ww_si", &["quantities"]),
        ],
        notes: vec![],
    }
}

/// The features of the dependency `name` in `manifest`, `None` when it doesn't list the dependency.
fn listed_features(manifest: &DocumentMut, name: &str) -> Option<Array> {
    let line = manifest.get("dependencies")?.get(name)?;
    let features = line.get("features").and_then(Item::as_array);
    Some(features.cloned().unwrap_or_default())
}

/// The printed manifest with paths instead of Git addresses: a crate of this repository, or Cargo's checkout of the
/// commit that `Cargo.lock` pins. The lock lists the dependencies of the original crate, which may reach `ww_si` only
/// through another one, so it can't resolve the printed crate's own. A crate of the device's own project gets its
/// features from the original manifest, as its owner would write them.
fn local_manifest(printed: &PrintedCrate, source: Option<&Path>) -> String {
    let read = |path: PathBuf| {
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        text.parse::<DocumentMut>()
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    };
    let workspace = read(repository().join("Cargo.toml"));
    let original = source.map(|dir| read(dir.join("Cargo.toml")));
    let mut locked = CargoSources::default();
    locked.entry_dir = Some(repository().join("wire_weaver_cli"));
    let mut manifest: DocumentMut = printed
        .manifest
        .parse()
        .unwrap_or_else(|e| panic!("the printed manifest: {e}\n{}", printed.manifest));
    for dependency in &printed.dependencies {
        let name = dependency.name.as_str();
        let known = &workspace["workspace"]["dependencies"][name];
        let path = match known.get("path").and_then(Item::as_str) {
            Some(path) => repository().join(path),
            None => locked
                .locked_package_dir(name)
                .unwrap_or_else(|e| panic!("finding {name}: {e:#}")),
        };
        let mut line = InlineTable::new();
        line.insert("path", path.to_str().expect("a UTF-8 path").into());
        let features = match (dependency.git, &original) {
            (None, Some(original)) => {
                // a crate that the original reaches through another one: the features which that one turns on
                let through = |listed: (&str, &Item)| {
                    let path = workspace["workspace"]["dependencies"].get(listed.0)?;
                    let path = repository().join(path.get("path")?.as_str()?);
                    listed_features(&read(path.join("Cargo.toml")), name)
                };
                listed_features(original, name)
                    .or_else(|| {
                        let listed = original.get("dependencies")?.as_table_like()?;
                        listed.iter().find_map(through)
                    })
                    .unwrap_or_default()
            }
            _ => {
                line.insert("default-features", false.into());
                dependency.features.iter().copied().collect::<Array>()
            }
        };
        line.insert("features", Value::Array(features));
        manifest["dependencies"][name] = toml_edit::value(line);
    }
    manifest.to_string()
}

/// Both models have the same definitions, docs included, in whatever order.
#[track_caller]
fn assert_same(mut expected: ApiBundleOwned, mut printed: ApiBundleOwned, source: &PrintedCrate) {
    canonical_order(&mut expected);
    canonical_order(&mut printed);
    assert_same_text(&expected, &printed, source);
}

/// Equal as `{:#?}` shows them, which has every field: the model's own types don't compare.
#[track_caller]
fn assert_same_text(expected: &impl Debug, printed: &impl Debug, source: &PrintedCrate) {
    let (expected, printed) = (format!("{expected:#?}"), format!("{printed:#?}"));
    if expected == printed {
        return;
    }
    let (expected, printed): (Vec<_>, Vec<_>) =
        (expected.lines().collect(), printed.lines().collect());
    let same = expected
        .iter()
        .zip(&printed)
        .take_while(|(a, b)| a == b)
        .count();
    let around = |lines: &[&str]| {
        let from = same.saturating_sub(25);
        let lines: Vec<_> = lines.iter().skip(from).take(35).copied().collect();
        lines.join("\n")
    };
    panic!(
        "the models differ from line {same}\n--- the API's\n{}\n--- the printed crate's\n{}\n--- the source\n{}",
        around(&expected),
        around(&printed),
        source.lib_rs
    );
}

/// The API roots in the source of the crate `dir`, by the name of the trait.
fn roots_of(dir: &Path, found: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            roots_of(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let text = fs::read_to_string(&path).unwrap();
            let mut is_root = false;
            for line in text.lines().map(str::trim_start) {
                is_root |= line.starts_with("#[ww_api_root") || line.starts_with("#[chorus_bus");
                let name = line
                    .strip_prefix("pub ")
                    .unwrap_or(line)
                    .strip_prefix("trait ");
                if let (true, Some(name)) = (is_root, name) {
                    let end = name
                        .find(|c: char| !c.is_alphanumeric())
                        .unwrap_or(name.len());
                    found.push(name[..end].to_owned());
                    is_root = false;
                }
            }
        }
    }
}

#[test]
fn every_api_crate_has_a_test() {
    let mut in_source = vec![];
    for group in ["examples", "tests"] {
        for entry in fs::read_dir(repository().join(group)).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            let src = entry.path().join("src");
            // a directory without a source is what a removed crate leaves behind
            if name.ends_with("_api") && src.is_dir() {
                let mut roots = vec![];
                roots_of(&src, &mut roots);
                in_source.extend(
                    roots
                        .into_iter()
                        .map(|root| (format!("{group}/{name}"), root)),
                );
            }
        }
    }
    let left_out = LEFT_OUT.iter().map(|(dir, root, _why)| (*dir, *root));
    let mut tested: Vec<_> = CASES
        .iter()
        .copied()
        .chain(left_out)
        .map(|(dir, root)| {
            (
                dir.to_owned(),
                root.rsplit("::").next().unwrap_or(root).to_owned(),
            )
        })
        .collect();
    in_source.sort();
    tested.sort();
    assert_eq!(
        in_source, tested,
        "a root without a round trip: add it to `round_trips!`"
    );
}

choice! {
    /// What the oven does.
    pub enum Mode { Off, Heat, Hold }
}

/// The API of a prototype that no source declares: `ww_registry` wrote its model at start.
fn oven() -> ApiBundleOwned {
    static SETPOINT: Cell<Celsius> = Cell::new(20.0);
    static LED: Cell<bool> = Cell::new(false);
    static MODE: Cell<Mode> = Cell::new(Mode::Off);
    static GAIN: Cell<f32> = Cell::new(1.5);
    static STEPS: Cell<u16> = Cell::new(0);

    let storage: &'static mut Storage<8, 4096> = Box::leak(Box::new(Storage::new()));
    let mut app = Registry::new(storage, "oven");
    // --8<-- [start:prototype]
    app.version(1, 2, 3).doc("A test oven.");
    app.property("setpoint", &SETPOINT)
        .range(0.0..=100.0)
        .doc("Target.");
    app.property("led", &LED);
    app.property("mode", &MODE);
    app.property("gain", &GAIN).range(0.5..=2.25);
    app.property("steps", &STEPS).read_only();
    app.method("reset", || SETPOINT.set(20.0));
    // --8<-- [end:prototype]
    let app = app.freeze();
    assert_eq!(app.error(), None);
    ApiBundleOwned::from_ww_bytes_owned(app.introspection()).expect("the model decodes")
}

/// The book shows the prototype and the crate printed from it (`docs/advanced/prototype_to_project.md`).
#[test]
fn book_output_registry_as_a_crate() {
    let bundle = oven();
    let printed = trait_print::print(&bundle).unwrap_or_else(|e| panic!("printing: {e:#}"));
    assert_eq!(printed.name, "oven");
    assert!(
        printed.lib_rs.contains("#[effect(edit)]"),
        "{}",
        printed.lib_rs
    );
    assert!(
        printed
            .notes
            .iter()
            .any(|note| note.contains("doesn't say what the items")),
        "{:?}",
        printed.notes
    );
    let notes: String = printed
        .notes
        .iter()
        .map(|note| format!("note: {note}\n"))
        .collect();
    book_outputs::check("api_trait/oven.rs", &printed.lib_rs);
    book_outputs::check("api_trait/oven.toml", &printed.manifest);
    book_outputs::check("api_trait/notes.txt", &notes);
    let mut again = walk("registry", &printed, None, &bundle.root.trait_name);

    // the registry says no effects, a trait must
    let mut expected = bundle;
    for bundle in [&mut expected, &mut again] {
        canonical_order(bundle);
        without_meta(&mut bundle.root);
    }
    assert_eq!(expected.wire, again.wire);
    assert_eq!(expected.ext_crates.first(), again.ext_crates.first());
    assert_same_text(&expected.root, &again.root, &printed);
    assert_same_text(&own_types(&expected), &own_types(&again), &printed);
}

ww_si::unit! {
    /// A widget on the shelf.
    pub struct Widget = "widget", base;
    /// Twelve widgets.
    pub struct Box12 = "box", base(Widget), Exact(12 / 1);
}

/// The model that `ww_registry` writes for a prototype with units of its own.
fn shelf() -> ApiBundleOwned {
    static STOCK: Cell<Fixed<Widget, One, u16, Range<5, 90>>> = Cell::new(5);
    static BOXES: Cell<Fixed<Box12, One, u8>> = Cell::new(0);

    let storage: &'static mut Storage<8, 4096> = Box::leak(Box::new(Storage::new()));
    let mut app = Registry::new(storage, "shelf");
    app.property("stock", &STOCK);
    app.property("boxes", &BOXES);
    let app = app.freeze();
    assert_eq!(app.error(), None);
    ApiBundleOwned::from_ww_bytes_owned(app.introspection()).expect("the model decodes")
}

/// The ids of a prototype's own units name the firmware's crate, here this test's, and the model lists only the
/// registry's name: the units are still the printed crate's own.
#[test]
fn a_prototypes_own_units_are_printed() {
    let bundle = shelf();
    let printed = trait_print::print(&bundle).unwrap_or_else(|e| panic!("printing: {e:#}"));
    for line in [
        "pub struct Widget = \"widget\", base;",
        "pub struct Box12 = \"box\", base(Widget), ",
    ] {
        assert!(printed.lib_rs.contains(line), "{}", printed.lib_rs);
    }
    let mut again = walk("shelf", &printed, None, &bundle.root.trait_name);
    let mut expected = bundle;
    for bundle in [&mut expected, &mut again] {
        canonical_order(bundle);
        without_meta(&mut bundle.root);
    }
    assert_same_text(&expected.root, &again.root, &printed);
}

/// An API with a unit of its own, defaults and bounds that leave out zero.
const SHOP: &str = r#"//! A shop
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::origins::Celsius;
use ww_si::prefix::{Milli, One};
use ww_si::units::{Item, Kelvin, Ratio, Volt};
use ww_si::{Fixed, Index, IndexFrom1, Millis, Point, Range, RangeDec};

ww_si::unit! {
    /// A widget on the shelf.
    pub struct Widget = "widget", base;
}

/// A shop.
#[ww_api_root]
#[effect(edit)]
pub trait Shop {
    /// On the shelf.
    property!(rw stock: Fixed<Widget, One, u32, Range<0, 100>>);
    property!(rw limits: Limits);
    fn wait(#[default = Fixed::new(5)] timeout: Millis<u16>);
    fn raise(#[default = Level::new(7)] level: Fixed<Volt, Milli, u16>);
    fn pause(#[default = Pause::new(9)] pause: Millis<u32>);
}

#[derive_shrink_wrap(borrowed, owned(feature = "std"))]
pub struct Limits {
    pub count: u8,
    #[default = <Fixed<Volt, Milli, u16, Range<5, 90>>>::bounded(6)]
    pub supply: Fixed<Volt, Milli, u16, Range<5, 90>>,
    #[default = <Fixed<Ratio, One, f32, RangeDec<50, 225, -2>>>::bounded(1.0)]
    pub gain: Fixed<Ratio, One, f32, RangeDec<50, 225, -2>>,
    #[default = Point::new(<Fixed<Kelvin, One, f64, RangeDec<10, 40, 0>>>::bounded(20.0))]
    pub ambient: Point<Celsius, Fixed<Kelvin, One, f64, RangeDec<10, 40, 0>>>,
    #[default = <IndexFrom1<Item, u8>>::bounded(3)]
    pub channel: IndexFrom1<Item, u8>,
    #[default = <IndexFrom1<Item, u8, Range<2, 4>>>::bounded(3)]
    pub motor: IndexFrom1<Item, u8, Range<2, 4>>,
    #[default = Index::at(<Fixed<Item, One, u8, Range<3, 7>>>::bounded(3))]
    pub slot: Index<Item, u8, Range<3, 7>>,
    #[default = Fixed::new(1)]
    pub spare: Fixed<Item, One, u8>,
}
"#;

/// A device doesn't say the value of a field's default. A type whose bounds may leave out zero has no `Default`, so
/// its printed value is one within the bounds.
#[test]
fn a_bounded_fields_default_is_within_its_bounds() {
    let bundle = walk("limits_source", &fixture("shop", SHOP), None, "Shop");
    let printed = trait_print::print(&bundle).unwrap_or_else(|e| panic!("printing: {e:#}"));
    let source: String = printed.lib_rs.split_whitespace().collect();
    for default in [
        "<Fixed<Volt,Milli,u16,Range<5,90>>>::bounded(5)",
        "<Fixed<Ratio,One,f32,RangeDec<50,225,-2>>>::bounded(1.375)",
        "<Point<Celsius,Fixed<Kelvin,One,f64,RangeDec<10,40,0>>>>::new(\
         <Fixed<Kelvin,One,f64,RangeDec<10,40,0>>>::bounded(25.0))",
        "<IndexFrom1<Item,u8>>::bounded(1)",
        "<IndexFrom1<Item,u8,Range<2,4>>>::bounded(2)",
        "<Index<Item,u8,Range<3,7>>>::at(Fixed::<_,_,u8,Range<3,7>>::bounded(3))",
        "Default::default()",
    ] {
        let attribute = format!("#[default={default}]");
        assert!(source.contains(&attribute), "{default}: {}", printed.lib_rs);
    }
    let again = walk("limits", &printed, None, "Shop");
    assert_same(bundle, again, &printed);
}

/// The values of two types can start with one name, `Fixed` among them: each is printed with a name of its own.
#[test]
fn defaults_of_several_types_have_several_names() {
    let mut bundle = walk("names_source", &fixture("shop", SHOP), None, "Shop");
    // two modules of a device's source can have an alias of one name
    let pause = bundle.root.items.iter_mut().find(|i| i.ident == "pause");
    let ApiItemKindOwned::Method { args, .. } = &mut pause.expect("the method pause").kind else {
        panic!("pause is a method");
    };
    args[0].default = Some("Level :: new (9)".to_owned());

    let printed = trait_print::print(&bundle).unwrap_or_else(|e| panic!("printing: {e:#}"));
    let source: String = printed.lib_rs.split_whitespace().collect();
    for text in [
        "fnwait(#[default=Fixed::new(5)]timeout:Millis<u16>);",
        "fnraise(#[default=Level::new(7)]level:Fixed<Volt,Milli,u16>);",
        "fnpause(#[default=Level2::new(9)]pause:Millis<u32>);",
        "pubtypeLevel=Fixed<Volt,Milli,u16>;",
        "pubtypeLevel2=Millis<u32>;",
    ] {
        assert!(source.contains(text), "{text}: {}", printed.lib_rs);
    }
    assert!(!source.contains("pubtypeFixed"), "{}", printed.lib_rs);
}

fn without_meta(level: &mut ApiLevelOwned) {
    level.meta = None;
    for item in &mut level.items {
        item.meta = None;
    }
}

/// The printed manifest with the crates of this repository by path. Those of other repositories stay as printed: the
/// copied `Cargo.lock` pins them to the commits this repository uses.
fn checkable_manifest(printed: &PrintedCrate) -> String {
    let text = fs::read_to_string(repository().join("Cargo.toml")).unwrap();
    let workspace: DocumentMut = text.parse().unwrap();
    let mut manifest: DocumentMut = printed.manifest.parse().unwrap();
    for dependency in &printed.dependencies {
        let name = dependency.name.as_str();
        let known = &workspace["workspace"]["dependencies"][name];
        let Some(path) = known.get("path").and_then(Item::as_str) else {
            continue;
        };
        let path = repository().join(path);
        let line = manifest["dependencies"][name]
            .as_inline_table_mut()
            .expect("a printed dependency is an inline table");
        line.remove("git");
        line.insert("path", path.to_str().expect("a UTF-8 path").into());
    }
    manifest.to_string()
}

/// rustc takes the printed crates, macros expanded: the oven, a prototype with units of its own, and an API with a
/// unit, defaults and bounds.
///
/// Cargo builds `ww_api` and its macros again in a target directory of its own, longer than nextest's hang limit on a
/// clean checkout, so `just test-printed-crates` runs this one.
#[test]
#[ignore = "run by `just test-printed-crates`"]
fn printed_crates_compile() {
    let shop = walk("check_source", &fixture("shop", SHOP), None, "Shop");
    let bundles = [oven(), shelf(), shop];
    // the same directory each time: only the first run builds the dependencies
    let dir = repository().join("target/ww_trait_print/check");
    let mut members = Array::new();
    for bundle in &bundles {
        let printed = trait_print::print(bundle).unwrap_or_else(|e| panic!("printing: {e:#}"));
        let member = dir.join(&printed.name);
        fs::create_dir_all(member.join("src")).unwrap();
        fs::write(member.join("Cargo.toml"), checkable_manifest(&printed)).unwrap();
        fs::write(member.join("src/lib.rs"), &printed.lib_rs).unwrap();
        members.push(printed.name);
    }
    let workspace = format!("[workspace]\nresolver = \"3\"\nmembers = {members}\n");
    fs::write(dir.join("Cargo.toml"), workspace).unwrap();
    fs::copy(repository().join("Cargo.lock"), dir.join("Cargo.lock")).unwrap();

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    // what the cargo that runs this test says about this crate
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy();
        if (key.starts_with("CARGO_") && key != "CARGO_HOME") || key.starts_with("RUSTFLAGS") {
            command.env_remove(key.as_ref());
        }
    }
    let output = command
        .args(["check", "--workspace", "--offline", "--target-dir"])
        .arg(dir.join("target"))
        .env("CARGO_BUILD_BUILD_DIR", dir.join("target"))
        .current_dir(&dir)
        .output()
        .expect("running cargo check");
    assert!(
        output.status.success(),
        "cargo check of the printed crates in {}:\n{}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The definitions of the API's own crate. Those of exact_units come from its source for the printed crate, and from
/// the registry's description for the device, which has no docs of theirs.
fn own_types(bundle: &ApiBundleOwned) -> Vec<&TypeLocationOwned> {
    let types = bundle.types.iter();
    types
        .filter(|ty| matches!(ty, TypeLocationOwned::InLine { crate_idx, .. } if crate_idx.0 == 0))
        .collect()
}

/// A type that the device left out and no snapshot has is an error with its name, never a gap in the trait.
#[test]
fn a_trait_left_out_is_named() {
    let source = repository().join("tests/skipped_root_api");
    let mut bundle = wire_weaver_core::load(&source, Some("SkippedRoot".to_owned()), true).unwrap();
    let ApiItemKindOwned::Trait { trait_idx, .. } = bundle.root.items[0].kind else {
        panic!("the first item is a trait");
    };
    let location = &mut bundle.traits[trait_idx.0 as usize];
    let ApiLevelLocationOwned::InLine { crate_idx, .. } = location else {
        panic!("the walker gives every definition");
    };
    *location = ApiLevelLocationOwned::SkippedFullVersion {
        crate_idx: *crate_idx,
        trait_name: "Port".to_owned(),
        signature: vec![0; 8],
    };
    let error = format!("{:#}", trait_print::print(&bundle).unwrap_err());
    assert!(
        error.contains("skipped_dep_api::Port") && error.contains("ww api fetch"),
        "{error}"
    );
}
