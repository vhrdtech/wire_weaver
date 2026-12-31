//! Server scaffold: a starting point for the user side of a server, with a stub for every handler
//! [gen_server](crate::gen_server) expects to be implemented on the server struct.
//!
//! Handler names and signatures must stay in sync with `codegen/api_server.rs`.
use crate::codegen::CodegenBundle;
use crate::codegen::omit::{Omissions, Omit};
use crate::codegen::server::arming::is_arming;
use crate::codegen::server::levels::Lifecycle;
use crate::codegen::server::shared::{Receivers, shareable_paths};
use crate::codegen::ty_def::{TyPos, ty_def};
use crate::codegen::util::dotted;
use crate::const_model::{ConstModel, ConstModelKind};
use crate::handler_model::{HandlerKind, HandlerModel};
use crate::method_model::{MethodModel, MethodModelKind};
use crate::property_model::{PropertyModel, PropertyModelKind};
use crate::receiver_model::ReceiverModel;
use anyhow::{Context, Result, anyhow};
use convert_case::{Case, Casing};
use std::fmt::Write;
use ww_numeric::{NumericAnyTypeOwned, NumericBaseType};
use ww_self::{
    ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, Batching, Delivery, FlowControl, Multiplicity,
    PropertyAccess, StreamFnRef, TypeOwned,
};

/// Server scaffold generation configuration, same meaning as the `ww_codegen!` arguments.
pub struct ServerScaffoldConfig {
    /// Name of the server struct to generate.
    pub server_struct: String,
    pub no_alloc: bool,
    pub use_async: bool,
    /// Which handlers are `async fn` (SRV-21); empty means all follow `use_async`.
    pub handler_model: String,
    /// Which items are shared, their handlers taking `&self` (SRV-65); empty means every item is exclusive.
    pub receiver_model: String,
    /// Empty means `_=immediate`.
    pub method_model: String,
    /// Empty means `_=get_set`.
    pub property_model: String,
    /// Empty means `_=const`.
    pub const_model: String,
    /// Path to the medium type passed to handlers in `wire_weaver::Context`, `()` if None.
    pub medium: Option<String>,
    /// `#[optional]` items or groups to leave out, `"i2c.pullups"` (API-16): no stubs for them, passed on to
    /// `ww_codegen!(.., omit = [..])`.
    pub omit: Vec<String>,
    /// `+observe` properties or traits this server doesn't observe (SRV-132), `"bus.errors"`, `"bus"`: nothing to
    /// observe them with, passed on to `ww_codegen!(.., not_observed = [..])`.
    pub not_observed: Vec<String>,
    /// Levels sampled through observe cells (API-50), by their `ObserveState` field (`root_foc`): passed on to
    /// `ww_codegen!(.., observe_cells = "..")`, with a `static` `<Level>Cells` each.
    pub observe_cells: Vec<String>,
    /// `false`: `ww_codegen!(.., observe_samples = false)` (SRV-56), no samples of `+batched` properties taken.
    pub observe_samples: bool,
    /// `false`: `ww_codegen!(.., holds = false)` (SRV-122), no level of this server can be armed.
    pub holds: bool,
    /// `true`: `ww_codegen!(.., lock = true)` (CBUS-26), with the `static` lock of the device.
    pub lock: bool,
    /// `ww_codegen!(.., introspect = "..")`: `"no_docs"`, `"with_docs"`; empty leaves it out (disabled).
    pub introspect: String,
    /// `ww_codegen!(.., introspect_compression = "..")` (INT-16): `"lz4"`; empty leaves it out (none).
    pub introspect_compression: String,
}

/// Generates Rust source of a server struct, an impl block with a stub for every handler, each returning
/// `Unimplemented` (or doing nothing, where there is no result to return), and a `ww_codegen!` invocation
/// generating the server dispatcher for them.
///
/// `crate_paths` names the root's own module, in a crate with several roots (`CratePaths::trait_module`, EVO-37,
/// TOOL-32): `CratePaths::default()` for a crate with one root, printed with every crate named by its own name.
///
/// The output is not formatted, run it through rustfmt.
pub fn gen_server_scaffold(
    api_bundle: &ww_self::ApiBundleOwned,
    config: &ServerScaffoldConfig,
    crate_paths: &crate::transform::CratePaths,
) -> Result<String> {
    let api_bundle = &CodegenBundle::new(api_bundle, crate_paths);
    let method_model_str = if config.method_model.is_empty() {
        "_=immediate"
    } else {
        config.method_model.as_str()
    };
    let property_model_str = if config.property_model.is_empty() {
        "_=get_set"
    } else {
        config.property_model.as_str()
    };
    let method_model =
        MethodModel::parse(method_model_str).context("failed to parse method model")?;
    let property_model =
        PropertyModel::parse(property_model_str).context("failed to parse property model")?;
    let const_model =
        ConstModel::parse(&config.const_model).context("failed to parse const model")?;
    let handler_model =
        HandlerModel::parse(&config.handler_model).context("failed to parse handler model")?;
    let receiver_model =
        ReceiverModel::parse(&config.receiver_model).context("failed to parse receiver model")?;
    let mut shareable = vec![];
    shareable_paths(api_bundle, &api_bundle.root, &mut vec![], &mut shareable);
    if let Some(e) = receiver_model
        .check(shareable.iter().map(String::as_str))
        .first()
    {
        return Err(anyhow!("{e}"));
    }

    let omit: Vec<Omit> = config.omit.iter().map(Omit::always).collect();
    let mut omissions = Omissions::resolve(api_bundle, &omit).map_err(|e| anyhow!(e))?;
    omissions.leave_out_arming(api_bundle, config.holds);
    let mut observed = super::observe::Observe::collect(
        api_bundle,
        &omissions,
        &property_model,
        config.observe_samples,
        None,
        false,
    );
    observed
        .leave_out(&config.not_observed)
        .map_err(|e| anyhow!(e))?;
    if !config.observe_samples && !config.observe_cells.is_empty() {
        return Err(anyhow!(
            "--observe-cells has nothing to do with --no-observe-samples: no batches are generated"
        ));
    }
    if !observed.use_cells(&config.observe_cells).is_empty() {
        return Err(anyhow!(
            "--observe-cells: {:?} names a level without +batched properties; levels: {}",
            config.observe_cells,
            observed.batched_levels().join(", ")
        ));
    }
    let cells = !config.observe_cells.is_empty();
    let observe_state = if cells {
        "api_impl::ObserveState<api_impl::ObserveBatches<'static>>"
    } else {
        "api_impl::ObserveState"
    };
    let observe = observed.is_enabled();
    let observe_batched = observed.has_samples();

    let root = &api_bundle.root;
    let crate_name_raw = root.crate_name(api_bundle)?;
    let root_modules = api_bundle
        .trait_module(crate_name_raw, &root.trait_name)
        .to_vec();
    let crate_name = crate_name_raw.replace('-', "_");
    let out_trait = if config.use_async {
        "EventOut"
    } else {
        "BlockingEventOut"
    };
    let cx = match &config.medium {
        Some(medium) => format!("_cx: &mut Context<'_, impl {out_trait}, {medium}>, "),
        None => format!("_cx: &mut Context<'_, impl {out_trait}>, "),
    };
    let mut s = Scaffold {
        api_bundle,
        no_alloc: config.no_alloc,
        use_async: config.use_async,
        cx,
        handler_model,
        receiver_model,
        current: String::new(),
        method_model,
        property_model,
        const_model,
        omissions,
        fields: String::new(),
        consts: String::new(),
        handlers: String::new(),
        positioned: false,
        staged: false,
        observable: observed.observable(),
    };
    s.level(root, None, "root".into(), 0, "", &[], None)?;
    if s.positioned {
        writeln!(
            s.fields,
            "/// Sessions of counted and reliable streams opened so far, see `new_stream_session`
             pub stream_sessions: u32,"
        )?;
        writeln!(
            s.handlers,
            "/// Number of a new session of a counted or reliable stream, when a host opens one.\n\
             fn new_stream_session(&mut self) -> u32 {{\n\
             // TODO: put a boot counter into the high bits (or use a random number), so that a cursor from\n\
             // before a reboot doesn't match a new session\n\
             self.stream_sessions = self.stream_sessions.wrapping_add(1);\n\
             self.stream_sessions\n\
             }}\n"
        )?;
    }

    if cells {
        let readers: Vec<String> = config
            .observe_cells
            .iter()
            .map(|l| format!("{}.reader().unwrap()", l.to_uppercase()))
            .collect();
        writeln!(
            s.fields,
            "/// Observed properties (SRV-18): what hosts observe and when it is due, see `poll_properties`;
             /// `ObserveState::new(limits, api_impl::ObserveBatches::new(ww_stream::batch::DEFAULT_POLICY, {}))`
             /// (on a firmware `ObserveBatches::init(STATIC_CELL.uninit(), ..)`, built in place, and
             /// `ObserveState<&'static mut ObserveBatches<'static>>`); the levels on observe cells take samples in place through their cells' writer, the others with
             /// `observe.samplers().<level>.sample(t, ..)` (API-39, API-50)
             pub observe: {observe_state},",
            readers.join(", ")
        )?;
    } else if observe_batched {
        writeln!(
            s.fields,
            "/// Observed properties (SRV-18): what hosts observe and when it is due, see `poll_properties`;
             /// `ObserveState::new(limits, api_impl::ObserveBatches::new(ww_stream::batch::DEFAULT_POLICY))` (on a
             /// firmware `ObserveBatches::init(STATIC_CELL.uninit(), ..)`, built in place in a `static`), take
             /// samples of `+batched` properties with `observe.samplers().<level>.sample(t, ..)` (or `split()` the
             /// batches for an interrupt) (API-39)
             pub observe: api_impl::ObserveState,"
        )?;
    } else if observe {
        writeln!(
            s.fields,
            "/// Observed properties (SRV-18): what hosts observe and when it is due, see `poll_properties`
             pub observe: api_impl::ObserveState,"
        )?;
    }
    if observe {
        writeln!(
            s.handlers,
            "/// Settings and send state of observed properties, for `Observe` requests and `poll_properties`.\n\
             fn observe_state(&mut self) -> &mut {observe_state} {{\n\
             &mut self.observe\n\
             }}\n"
        )?;
    }

    if s.staged {
        writeln!(
            s.fields,
            "/// Values written to `#[staged]` properties that wait for a commit (API-66), `StagedState::new()`\n\
             pub staged: api_impl::StagedState,"
        )?;
        writeln!(
            s.handlers,
            "/// Where writes to `#[staged]` properties wait: a commit gives them to their handlers.\n\
             fn staged_state(&mut self) -> &mut api_impl::StagedState {{\n\
             &mut self.staged\n\
             }}\n"
        )?;
    }

    let lifecycle =
        Lifecycle::collect(api_bundle, &s.omissions, None, config.holds).map_err(|e| anyhow!(e))?;
    lifecycle_accessors(&lifecycle, &mut s)?;

    if config.lock {
        writeln!(
            s.handlers,
            "/// The lock of the device: asked before a handler that leaves a lasting change.\n\
             fn node_lock(&self) -> &wire_weaver::lock::NodeLock {{\n\
             &LOCK\n\
             }}\n"
        )?;
    }

    let server = &config.server_struct;
    let medium = match &config.medium {
        Some(medium) => format!("medium = {medium:?},\n"),
        None => String::new(),
    };
    let omit = if config.omit.is_empty() {
        String::new()
    } else {
        format!("omit = {:?},\n", config.omit)
    };
    let not_observed = if config.not_observed.is_empty() {
        String::new()
    } else {
        format!("not_observed = {:?},\n", config.not_observed)
    };
    let const_model = if config.const_model.is_empty() {
        String::new()
    } else {
        format!("const_model = {:?},\n", config.const_model)
    };
    // samples per batch of `+batched` properties: the device's choice
    let observe_batch = if observe_batched {
        format!("observe_batch = {DEFAULT_BATCH},\n")
    } else {
        String::new()
    };
    let observe_cells = if cells {
        format!("observe_cells = {:?},\n", config.observe_cells.join(", "))
    } else {
        String::new()
    };
    let observe_samples = if config.observe_samples {
        String::new()
    } else {
        "observe_samples = false,\n".to_string()
    };
    let holds = if config.holds { "" } else { "holds = false,\n" };
    let lock = if config.lock { "lock = true,\n" } else { "" };
    // a static ring per cells level: the control loop or interrupt keeps its writer
    let mut statics = String::new();
    if config.lock {
        writeln!(
            statics,
            "/// The lock of the device (CBUS-26), one for all its servers. Call `LOCK.start(mode, cause)` with the kept\n\
             /// mode when the device starts, and `LOCK.open_for(BUTTON_WINDOW_DEFAULT)` when its button is pressed.\n\
             pub static LOCK: wire_weaver::lock::NodeLock = wire_weaver::lock::NodeLock::new(now);\n\n\
             /// Time since the device started, on its monotonic clock.\n\
             fn now() -> wire_weaver::lifecycle::Instant {{\n\
             todo!()\n\
             }}\n"
        )?;
    }
    if lifecycle.is_enabled() {
        writeln!(
            statics,
            "/// Who armed the device's levels (SRV-122), one table for all its servers: give it to each\n\
             /// `ww_device::Server` with `with_arming(&ARMS)`, and answer `levels()` of the backend with this\n\
             /// server. An array of levels has 4 places, `hold_elements = N` in `ww_codegen!` says otherwise.\n\
             pub static ARMS: ww_device::arming::Arms<{{ api_impl::PLACES }}> =\n\
             ww_device::arming::Arms::new(&api_impl::ARMING);\n"
        )?;
    }
    if lifecycle.is_enabled() {
        for (name, _) in lifecycle.accessors() {
            writeln!(
                statics,
                "/// The driver `{name}` hands out. No step may block or switch anything on.\n\
                 pub struct {steps} {{}}\n\n\
                 impl wire_weaver::lifecycle::Lifecycle for {steps} {{\n\
                 fn on_host_lost(&mut self, _now: wire_weaver::lifecycle::Instant) -> \
                 wire_weaver::lifecycle::Step {{\n\
                 // TODO: one step of the ramp, `Step::Again` until it is over\n\
                 wire_weaver::lifecycle::Step::Done\n\
                 }}\n\
                 }}\n",
                steps = steps_ident(&name)
            )?;
        }
    }
    if observe {
        writeln!(
            statics,
            "/// Changes made outside the server state and the server task's wake (SRV-25):\n\
             /// `OBSERVE.mark_changed_<name>()` from any task or interrupt. Give it to `observe.with_signal(&OBSERVE)`;\n\
             /// the server task waits on `OBSERVE.wait()` next to `wait_until(observe.next_wake(now))`.\n\
             pub static OBSERVE: api_impl::ObserveSignal = api_impl::ObserveSignal::new();\n"
        )?;
    }
    for level in &config.observe_cells {
        let ty = format!("{}Cells", level.to_case(Case::Pascal));
        writeln!(
            statics,
            "/// Observe cells of `{level}` (API-50): rows the control loop or interrupt writes in place with\n\
             /// `{name}.writer()` (once, kept), `poll_properties` reads through `{name}.reader()`. 32 rows wait\n\
             /// between two polls.\n\
             pub static {name}: api_impl::{ty}<32> = api_impl::{ty}::new();\n",
            name = level.to_uppercase()
        )?;
    }
    let trait_name = &root.trait_name;
    let root_path_dotted = root_crate_path(&crate_name, &root_modules, trait_name, "::");
    let root_path_spaced = root_crate_path(&crate_name, &root_modules, trait_name, " :: ");
    let mut out = String::new();
    writeln!(
        out,
        "// Server scaffold for `{root_path_dotted}`, generated by `ww api scaffold`.\n\
         // Every handler is a stub returning Unimplemented, replace them with real implementations.\n\
         use wire_weaver::prelude::*;\n"
    )?;
    // where the API's wire version lives (EVO-31, EVO-37): the API crate's Cargo.toml, which the scaffold doesn't
    // write; a root in a module is one of several and takes the `roots` table instead of the crate-level `wire`
    // w0, the design line (EVO-41): a new API starts there, and leaves it at its first release
    let design_line = "// w0 is the design line: breaks are accepted, `ww api save` keeps a preliminary snapshot\n\
                       // that saving again replaces, and `#[since]` is refused. Move to w1.0 at the first release.\n\
                       // Breaks are free for calls only: the link handshake catches them, and nothing sent outlives\n\
                       // the build. A stored value (settings, a file) does: move to w1.0 before storing any.\n";
    if root_modules.is_empty() {
        match api_bundle.wire {
            Some(wire) => writeln!(
                out,
                "// Wire version of the API: `{wire}`, `[package.metadata.wire_weaver] wire` in {crate_name}'s Cargo.toml.\n{}",
                if wire.is_design_line() {
                    design_line
                } else {
                    ""
                }
            )?,
            None => writeln!(
                out,
                "// {crate_name} declares no wire version, and link setup decides on it: add to its Cargo.toml\n\
                 // [package.metadata.wire_weaver]\n\
                 // wire = \"w0.0\"\n{design_line}"
            )?,
        }
    } else {
        let key = crate::transform::root_key(&root_modules, trait_name);
        match api_bundle.wire {
            Some(wire) => writeln!(
                out,
                "// Wire version of the API root `{key}`: `{wire}`, `[package.metadata.wire_weaver.roots]` in \
                 {crate_name}'s Cargo.toml (EVO-37).\n{}",
                if wire.is_design_line() {
                    design_line
                } else {
                    ""
                }
            )?,
            None => writeln!(
                out,
                "// {crate_name} declares no wire version for the root `{key}`, and link setup decides on it: add \
                 to its Cargo.toml\n\
                 // [package.metadata.wire_weaver.roots]\n\
                 // \"{key}\" = \"w0.0\"\n{design_line}"
            )?,
        }
    }
    out.push_str(&statics);
    writeln!(out, "pub struct {server} {{\n{}}}\n", s.fields)?;
    writeln!(out, "impl {server} {{\n{}}}\n", s.handlers)?;
    if !s.consts.is_empty() {
        writeln!(
            out,
            "/// Values of the `const` items, served without a handler.\n\
             impl api_impl::{trait_name}Consts for {server} {{\n{}}}\n",
            s.consts
        )?;
    }
    let introspect = [
        ("introspect", &config.introspect),
        ("introspect_compression", &config.introspect_compression),
    ]
    .iter()
    .filter(|(_, v)| !v.is_empty())
    .map(|(k, v)| format!("{k} = {v:?},\n"))
    .collect::<String>();
    let handler_model = if config.handler_model.is_empty() {
        String::new()
    } else {
        format!("handler_model = {:?},\n", config.handler_model)
    };
    let receiver_model = if config.receiver_model.is_empty() {
        String::new()
    } else {
        format!("receiver_model = {:?},\n", config.receiver_model)
    };
    writeln!(
        out,
        "mod api_impl {{\n\
         wire_weaver::ww_codegen!(\n\
         {root_path_spaced} for super::{server},\n\
         server = true, no_alloc = {}, use_async = {},\n\
         {handler_model}{receiver_model}method_model = {method_model_str:?},\n\
         property_model = {property_model_str:?},\n\
         {const_model}{omit}{not_observed}{medium}{observe_batch}{observe_cells}{observe_samples}{holds}{lock}{introspect});\n\
         }}",
        config.no_alloc, config.use_async
    )?;
    Ok(out)
}

/// What a server with levels that act without their host hands out (SRV-118): its gate, and the driver of each level
/// with steps.
fn lifecycle_accessors(lifecycle: &Lifecycle, s: &mut Scaffold<'_>) -> Result<()> {
    if !lifecycle.is_enabled() {
        if lifecycle.has_start_values() {
            writeln!(
                s.fields,
                "// TODO: no table of armed levels writes the start values of the API: call the generated\n\
                 // `write_start_values` once when the device starts, before a host can reach it"
            )?;
        }
        return Ok(());
    }
    if lifecycle.shows_arming() {
        writeln!(
            s.handlers,
            "/// Who has the device's levels, for the property `state` of `ww_arming::Arming`.\n\
             fn arming(&self) -> &ww_device::arming::Arms<{{ api_impl::PLACES }}> {{\n\
             &ARMS\n\
             }}\n"
        )?;
    }
    writeln!(
        s.handlers,
        "/// Which levels are held or on their way to the safe state: read before a handler that changes something.\n\
         ///\n\
         /// The end of a hold drops staged values and closes credit sinks. What a handler keeps itself, such as\n\
         /// items of a sink or a stream it started, is for the level's steps or the safe value's handler to stop.\n\
         fn lifecycle_gate(&self) -> &wire_weaver::lifecycle::Gate {{\n\
         ARMS.gate()\n\
         }}\n"
    )?;
    for (name, in_array) in lifecycle.accessors() {
        let steps = steps_ident(&name);
        let field = steps.to_case(Case::Snake);
        let (index, body) = if in_array {
            writeln!(
                s.fields,
                "// TODO: one {steps} per element\n// pub {field}: [{steps}; N],"
            )?;
            (
                ", _index_chain: [ww_client_server::ResourceIndex; 1]",
                "todo!(\"driver of the element {_index_chain:?}\")".to_string(),
            )
        } else {
            writeln!(
                s.fields,
                "/// The driver that brings the level to its safe state\npub {field}: {steps},"
            )?;
            ("", format!("&mut self.{field}"))
        };
        writeln!(
            s.handlers,
            "/// The driver whose steps bring the level to its safe state.\n\
             fn {name}(&mut self{index}) -> &mut {steps} {{\n\
             {body}\n\
             }}\n"
        )?;
    }
    Ok(())
}

/// The scaffold's driver of the level with the accessor `motor_lifecycle`: `MotorSteps`.
fn steps_ident(accessor: &str) -> String {
    let level = accessor.strip_suffix("_lifecycle").unwrap_or(accessor);
    format!("{level}_steps").to_case(Case::Pascal)
}

struct Scaffold<'a> {
    api_bundle: &'a CodegenBundle<'a>,
    no_alloc: bool,
    use_async: bool,
    /// `_cx: &mut Context<..>, ` argument every handler takes
    cx: String,
    handler_model: HandlerModel,
    /// Which items are shared (SRV-65): their method handlers, getters and the valid indices on their path take
    /// `&self`
    receiver_model: ReceiverModel,
    /// Dotted path of the item being scaffolded, for `handler_model` and `receiver_model`
    current: String,
    method_model: MethodModel,
    property_model: PropertyModel,
    const_model: ConstModel,
    omissions: Omissions,
    fields: String,
    /// Items of the `<Trait>Consts` impl
    consts: String,
    handlers: String,
    /// A counted or reliable stream was scaffolded: `new_stream_session` is needed
    positioned: bool,
    /// A `#[staged]` property was scaffolded: `staged_state` is needed
    staged: bool,
    /// Prefixed names of the observable properties: the generated code marks them changed after a write (SRV-57)
    observable: std::collections::BTreeSet<String>,
}

impl Scaffold<'_> {
    /// Mirrors `process_request_inner_recursive` and `level_matchers`: `prefix` is the chain of trait item
    /// idents handler names are prefixed with, `level_name_chain` is `root_<..>` used in valid indices handler
    /// names, `index_len` is the length of the index chain passed to handlers on this level, `item_path` the trait
    /// item idents from the root (for omitted items), `optional` what `omit = [..]` names to leave out the level's
    /// `#[optional]` `ww_impl!` (API-54).
    #[allow(
        clippy::too_many_arguments,
        reason = "the arguments are independent inputs, a parameter struct would only rename them"
    )]
    fn level(
        &mut self,
        level: &ApiLevelOwned,
        prefix: Option<&str>,
        level_name_chain: String,
        index_len: usize,
        path: &str,
        item_path: &[String],
        optional: Option<String>,
    ) -> Result<()> {
        // SRV-122: the armed levels of the device answer it, there is nothing to write
        if is_arming(self.api_bundle, level) {
            return Ok(());
        }
        let omitted = self.omissions.level(item_path);
        let crate_name = level.crate_name(self.api_bundle)?;
        let modules = self.api_bundle.trait_module(crate_name, &level.trait_name);
        let trait_path = root_crate_path(crate_name, modules, &level.trait_name, "::");
        let at = if path.is_empty() { "root" } else { path };
        writeln!(self.handlers, "// ---- {trait_path} at {at} ----")?;
        if let Some(name) = optional {
            writeln!(
                self.handlers,
                "// optional, all handlers of {at} can be left out with omit = [\"{name}\"]"
            )?;
        }
        writeln!(self.handlers)?;
        for item in &level.items {
            if omitted.contains_key(&item.id.0) {
                continue;
            }
            // an optional trait gets its note in its own section, and here above its valid indices if an array
            if let Some(optional) = &item.optional
                && !(matches!(item.kind, ApiItemKindOwned::Trait { .. })
                    && matches!(item.multiplicity, Multiplicity::Flat))
            {
                let name = optional.group.as_ref().unwrap_or(&item.ident);
                let is_const = matches!(
                    item.kind,
                    ApiItemKindOwned::Property {
                        access: PropertyAccess::Const,
                        ..
                    }
                );
                let out = if is_const {
                    &mut self.consts
                } else {
                    &mut self.handlers
                };
                writeln!(
                    out,
                    "// optional, can be left out with omit = [\"{}\"]",
                    item_path
                        .iter()
                        .chain([name])
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(".")
                )?;
            }
            let is_array = matches!(item.multiplicity, Multiplicity::Array { .. });
            if is_array {
                let receiver = if (Receivers {
                    model: &self.receiver_model,
                    beside: false,
                })
                .valid_indices_shared(
                    self.api_bundle,
                    level,
                    item,
                    &mut item_path.to_vec(),
                ) {
                    "&self"
                } else {
                    "&mut self"
                };
                self.valid_indices(item, &level_name_chain, index_len, path, receiver)?;
            }
            let item_index_len = index_len + is_array as usize;
            let name = match prefix {
                Some(prefix) => format!("{prefix}_{}", item.ident),
                None => item.ident.clone(),
            };
            // as codegen sees it: trait items only, no `[]` of an array
            self.current = dotted(item_path, &item.ident);
            match &item.kind {
                ApiItemKindOwned::Method {
                    args, return_ty, ..
                } => self.method(item, &name, item_index_len, args, return_ty)?,
                ApiItemKindOwned::Property {
                    ty,
                    access,
                    write_err_ty,
                    ..
                } => self.property(item, &name, item_index_len, ty, *access, write_err_ty)?,
                ApiItemKindOwned::Stream { is_up: true, .. }
                | ApiItemKindOwned::StreamFn { .. } => {
                    let stream = item.kind.as_stream_fn().expect("a stream");
                    self.stream_fn(item, &name, item_index_len, stream)?
                }
                ApiItemKindOwned::Stream { ty, is_up: false } => {
                    self.stream(item, &name, item_index_len, ty, false)?
                }
                ApiItemKindOwned::FlowSink { ty, flow } => {
                    self.flow(item, &name, item_index_len, *flow)?;
                    self.stream(item, &name, item_index_len, ty, false)?
                }
                ApiItemKindOwned::Keys { .. } => {
                    self.keys(level, item, prefix, index_len, item_path)?
                }
                ApiItemKindOwned::Mount { .. } => {
                    self.mount(level, item, &name, item_index_len, item_path)?
                }
                ApiItemKindOwned::Trait { .. } => {}
            }
        }
        for item in &level.items {
            if !matches!(item.kind, ApiItemKindOwned::Trait { .. })
                || omitted.contains_key(&item.id.0)
            {
                continue;
            }
            let is_array = matches!(item.multiplicity, Multiplicity::Array { .. });
            let child = item.get_as_level(self.api_bundle)?;
            let optional = item.optional.as_ref().map(|optional| {
                let name = optional.group.as_ref().unwrap_or(&item.ident);
                item_path
                    .iter()
                    .chain([name])
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(".")
            });
            let child_prefix = match prefix {
                Some(prefix) => format!("{prefix}_{}", item.ident),
                None => item.ident.clone(),
            };
            let child_path = format!(
                "{path}{}{}{}",
                if path.is_empty() { "" } else { "." },
                item.ident,
                if is_array { "[]" } else { "" }
            );
            let mut child_item_path = item_path.to_vec();
            child_item_path.push(item.ident.clone());
            self.level(
                child,
                Some(&child_prefix),
                format!("{level_name_chain}_{}", item.ident),
                index_len + is_array as usize,
                &child_path,
                &child_item_path,
                optional,
            )?;
        }
        Ok(())
    }

    /// Handlers of the key companion `keys` (SRV-62): `<array>_index_of` and `get_<array>_key`, always get/set; the
    /// key array takes the array's own valid indices and the `keys` stream needs no handler.
    fn keys(
        &mut self,
        level: &ApiLevelOwned,
        keys: &ApiItemOwned,
        prefix: Option<&str>,
        index_len: usize,
        item_path: &[String],
    ) -> Result<()> {
        let level_of_keys = ww_self::keys::keys_level(level, keys)?;
        let ApiItemKindOwned::Keys { of, .. } = &keys.kind else {
            unreachable!("keys_level accepted a Keys item")
        };
        let array = level
            .items
            .iter()
            .find(|item| item.id == *of)
            .expect("keys_level found the array");
        let array_name = match prefix {
            Some(prefix) => format!("{prefix}_{}", array.ident),
            None => array.ident.clone(),
        };
        writeln!(
            self.handlers,
            "// keyed!({} by ..): `{}_keys_send` announces each element on the `keys` stream\n",
            array.ident, array_name
        )?;
        let property_model = std::mem::take(&mut self.property_model);
        let result = level_of_keys.items.iter().try_for_each(|item| {
            let name = format!("{array_name}_{}", item.ident);
            self.current = format!("{}.{}", dotted(item_path, &keys.ident), item.ident);
            match &item.kind {
                ApiItemKindOwned::Method {
                    args, return_ty, ..
                } => self.method(item, &name, index_len, args, return_ty),
                ApiItemKindOwned::Property { ty, access, .. } => {
                    self.property(item, &name, index_len + 1, ty, *access, &None)
                }
                _ => Ok(()),
            }
        });
        self.property_model = property_model;
        result
    }

    /// Handlers of the mount slot `mount` (SRV-76): `get_<slot>_presence`, always a getter, and `<slot>_request`,
    /// which forwards a request under the slot's `api` or answers it `Unavailable`.
    fn mount(
        &mut self,
        level: &ApiLevelOwned,
        mount: &ApiItemOwned,
        name: &str,
        index_len: usize,
        item_path: &[String],
    ) -> Result<()> {
        let slot = ww_self::mount::slot_level(level, mount)?;
        writeln!(
            self.handlers,
            "// mount slot `{}`: `mark_changed_{name}_presence` tells observers when a backend comes or goes\n",
            mount.ident
        )?;
        let property_model = std::mem::take(&mut self.property_model);
        let result = slot.items.iter().try_for_each(|item| {
            self.current = format!("{}.{}", dotted(item_path, &mount.ident), item.ident);
            match &item.kind {
                ApiItemKindOwned::Property { ty, access, .. } => self.property(
                    item,
                    &format!("{name}_{}", item.ident),
                    index_len,
                    ty,
                    *access,
                    &None,
                ),
                _ => Ok(()),
            }
        });
        self.property_model = property_model;
        result?;
        self.current = format!("{}.request", dotted(item_path, &mount.ident));
        writeln!(
            self.handlers,
            "/// A request under the API mounted at `{}`: send it on with `request.path`, or answer `Unavailable`.\n\
             {}fn {name}_request(&mut self, {}{}request: ww_client_server::mount::MountRequest<'_, '_>) -> \
             ww_client_server::mount::MountAnswer<'_> {{\n\
             ww_client_server::mount::MountAnswer::Unavailable\n\
             }}\n",
            mount.ident,
            self.maybe_async(),
            self.cx,
            index_chain_arg(index_len),
        )?;
        Ok(())
    }

    fn valid_indices(
        &mut self,
        item: &ApiItemOwned,
        level_name_chain: &str,
        index_len: usize,
        path: &str,
        receiver: &str,
    ) -> Result<()> {
        writeln!(
            self.handlers,
            "/// Valid indices of `{path}{}{}[]`.\n\
             fn valid_indices_{level_name_chain}_{}({receiver}, {}) -> ValidIndices<'_> {{\n\
             // TODO: no index is valid until implemented\n\
             ValidIndices::range_u32(0..0)\n\
             }}\n",
            if path.is_empty() { "" } else { "." },
            item.ident,
            item.ident.to_case(Case::Snake),
            index_chain_arg(index_len),
        )?;
        Ok(())
    }

    fn method(
        &mut self,
        item: &ApiItemOwned,
        name: &str,
        index_len: usize,
        args: &[ww_self::ArgumentOwned],
        return_ty: &Option<TypeOwned>,
    ) -> Result<()> {
        let mut args_def = String::new();
        for arg in args {
            // same as the args struct fields handlers are called with, see api_common::args_structs
            let ty = self.ty(&arg.ty, !self.no_alloc)?;
            write!(args_def, "_{}: {ty}, ", arg.ident)?;
        }
        let return_ty = self.handler_result_ty(return_ty.as_ref())?;
        self.docs(item)?;
        if self.method_model.pick(name) == Some(MethodModelKind::Deferred) {
            writeln!(
                self.handlers,
                "// method_model: deferred, return Deferred and send the result later"
            )?;
        }
        writeln!(
            self.handlers,
            "{}fn {name}({}, {}{}{args_def}) -> RpcResult<{return_ty}> {{\n\
             Unimplemented.into()\n\
             }}\n",
            self.maybe_async(),
            self.receiver(),
            self.cx,
            index_chain_arg(index_len),
        )?;
        Ok(())
    }

    fn property(
        &mut self,
        item: &ApiItemOwned,
        name: &str,
        index_len: usize,
        ty: &TypeOwned,
        access: PropertyAccess,
        write_err_ty: &Option<TypeOwned>,
    ) -> Result<()> {
        if matches!(access, PropertyAccess::Const) {
            return self.const_item(item, name, index_len, ty);
        }
        self.staged |= item.is_staged();
        let value_ty = self.ty(ty, !self.no_alloc)?;
        // STD-16: the API's own error beside the common ones, or the common ones alone
        let err_ty = match write_err_ty {
            Some(ty) => format!(
                "wire_weaver::Error<'_, {}{}>",
                self.ty(ty, !self.no_alloc)?,
                self.detail_arg()
            ),
            None => format!("CommonError<'_{}>", self.detail_arg()),
        };
        let is_writable = matches!(
            access,
            PropertyAccess::WriteOnly | PropertyAccess::ReadWrite { .. }
        );
        let is_readable = !matches!(access, PropertyAccess::WriteOnly);
        let idx = index_chain_arg(index_len);
        let cx = self.cx.clone();
        let maybe_async = self.maybe_async();
        let receiver = self.receiver();
        match self
            .property_model
            .pick(&item.ident)
            .unwrap_or(PropertyModelKind::GetSet)
        {
            PropertyModelKind::GetSet => {
                if is_writable {
                    self.docs(item)?;
                    let observed_note = if self.observable.contains(name) {
                        format!(
                            "// observers get it after `SetResult::Set`: the generated code calls \
                             `mark_changed_{name}()`\n"
                        )
                    } else {
                        String::new()
                    };
                    writeln!(
                        self.handlers,
                        "{maybe_async}fn set_{name}(&mut self, {cx}{idx}_value: {value_ty}) -> SetResult<{err_ty}> {{\n\
                         {observed_note}\
                         Unimplemented.into()\n\
                         }}\n",
                    )?;
                }
                if is_readable {
                    self.docs(item)?;
                    writeln!(
                        self.handlers,
                        "{maybe_async}fn get_{name}({receiver}, {cx}{idx}) -> GetResult<{value_ty}, {err_ty}> {{\n\
                         Unimplemented.into()\n\
                         }}\n",
                    )?;
                }
            }
            PropertyModelKind::ValueOnChanged => {
                // generated code reads and writes `self.<name>[index_chain[0]]..` directly
                let field_ty = value_ty.replace("'_", "'static");
                for line in &item.docs {
                    writeln!(self.fields, "///{}", doc_line(line))?;
                }
                if index_len == 0 {
                    writeln!(self.fields, "pub {name}: {field_ty},")?;
                } else {
                    let mut array_ty = field_ty;
                    for i in (0..index_len).rev() {
                        array_ty = format!("[{array_ty}; N{i}]");
                    }
                    let indices: String = (0..index_len).map(|i| format!("[i{i}]")).collect();
                    writeln!(
                        self.fields,
                        "// TODO: indexed as self.{name}{indices}\n// pub {name}: {array_ty},"
                    )?;
                }
                if is_writable {
                    self.docs(item)?;
                    writeln!(
                        self.handlers,
                        "/// Called after `{name}` was changed by a client.\n\
                         {maybe_async}fn changed_{name}(&mut self, {cx}{idx}) {{}}\n",
                    )?;
                }
            }
        }
        Ok(())
    }

    /// A `const` item: an associated const or a `fn` of the `<Trait>Consts` impl, as `api_server::consts_trait`.
    fn const_item(
        &mut self,
        item: &ApiItemOwned,
        name: &str,
        index_len: usize,
        ty: &TypeOwned,
    ) -> Result<()> {
        for line in &item.docs {
            writeln!(self.consts, "///{}", doc_line(line))?;
        }
        match self.const_model.pick(&item.ident) {
            ConstModelKind::Const => {
                let ty = ty_def(self.api_bundle, ty, false, TyPos::Static)?.to_string();
                writeln!(
                    self.consts,
                    "// TODO: a Rust const, or const_model = \"{}=fn\" for a value fixed at boot or link time\n\
                     const {}: {ty} = todo!();\n",
                    item.ident,
                    name.to_case(Case::UpperSnake),
                )?;
            }
            ConstModelKind::Encoded => {
                let ty = ty_def(self.api_bundle, ty, false, TyPos::Static)?.to_string();
                writeln!(
                    self.consts,
                    "// TODO: the bytes, from the file build.rs writes with wire_weaver_core::answers\n\
                     const {}: wire_weaver::Encoded<{ty}> = todo!();\n",
                    name.to_case(Case::UpperSnake),
                )?;
            }
            ConstModelKind::Fn => {
                let ty = self.ty(ty, false)?;
                writeln!(
                    self.consts,
                    "fn {}(&self, {}) -> {ty} {{\n\
                     todo!()\n\
                     }}\n",
                    name.to_case(Case::Snake),
                    index_chain_arg(index_len),
                )?;
            }
        }
        Ok(())
    }

    fn stream(
        &mut self,
        item: &ApiItemOwned,
        name: &str,
        index_len: usize,
        ty: &TypeOwned,
        is_up: bool,
    ) -> Result<()> {
        let idx = index_chain_arg(index_len);
        let cx = self.cx.clone();
        let maybe_async = self.maybe_async();
        self.docs(item)?;
        writeln!(
            self.handlers,
            "{maybe_async}fn sideband_{name}(&mut self, {cx}{idx}_sideband: ww_client_server::StreamSideband) -> Option<ww_client_server::StreamSideband> {{\n\
             // TODO: None sends no reply\n\
             None\n\
             }}\n",
        )?;
        if !is_up {
            // same special cases as api_server::handle_stream
            let arg = match ty {
                TypeOwned::Tuple(elements) if elements.is_empty() => "_value: ()".into(),
                TypeOwned::Vec(inner)
                    if matches!(
                        inner.as_ref(),
                        TypeOwned::NumericAny(NumericAnyTypeOwned::Base(NumericBaseType::U8))
                    ) =>
                {
                    "_data: &wire_weaver::shrink_wrap::tail_bytes::TailBytes<'_>".into()
                }
                TypeOwned::MaxLen { .. } if ty.is_byte_slice(self.api_bundle)? => {
                    "_data: &wire_weaver::shrink_wrap::tail_bytes::TailBytes<'_>".into()
                }
                _ => format!("_value: {}", self.ty(ty, !self.no_alloc)?),
            };
            self.docs(item)?;
            writeln!(
                self.handlers,
                "{maybe_async}fn write_{name}(&mut self, {cx}{idx}{arg}) {{}}\n",
            )?;
        }
        Ok(())
    }

    /// A stream (device to host) as a stream function: its open handler, `close_`, `sideband_` for plain ones,
    /// and the state accessor and field of a counted, reliable or batched one.
    fn stream_fn(
        &mut self,
        item: &ApiItemOwned,
        name: &str,
        index_len: usize,
        stream: StreamFnRef<'_>,
    ) -> Result<()> {
        let idx = index_chain_arg(index_len);
        let cx = self.cx.clone();
        let maybe_async = self.maybe_async();
        let mut args_def = String::new();
        for arg in stream.args {
            // same as the args struct fields handlers are called with, see api_common::args_structs
            let ty = self.ty(&arg.ty, !self.no_alloc)?;
            write!(args_def, "_{}: {ty}, ", arg.ident)?;
        }
        let (return_ty, body) = match stream.return_ty {
            Some(_) => (
                self.handler_result_ty(stream.return_ty)?,
                "Unimplemented.into()",
            ),
            // nothing to decide: accept the open
            None => ("()".into(), "RpcResult::Ready(())"),
        };
        self.docs(item)?;
        writeln!(
            self.handlers,
            "///\n\
             /// Opens the stream (a new session): `Ok` / `Ready` starts it.\n\
             {maybe_async}fn {name}(&mut self, {cx}{idx}{args_def}) -> RpcResult<{return_ty}> {{\n\
             {body}\n\
             }}\n\
             \n\
             /// The host closed the stream.\n\
             {maybe_async}fn close_{name}(&mut self, {cx}{idx}) {{}}\n",
        )?;
        if stream.delivery == Delivery::Plain {
            writeln!(
                self.handlers,
                "{maybe_async}fn sideband_{name}(&mut self, {cx}{idx}_sideband: ww_client_server::StreamSideband) -> Option<ww_client_server::StreamSideband> {{\n\
                 // TODO: None sends no reply\n\
                 None\n\
                 }}\n",
            )?;
            if stream.batched.is_none() {
                return Ok(());
            }
        }
        let (delivery_state, kind, keeps) = match stream.delivery {
            Delivery::Counted => (
                "ww_stream::tx::Counted",
                "counted",
                // API-55: any `ww_stream::codec::CountedState`
                "positions, sessions; `ww_stream::codec::Compressed<ww_lz4::Encoder<..>>` compresses for hosts that \
                 decode it",
            ),
            Delivery::Reliable => (
                "ww_stream::tx::Reliable<ww_stream::store::RamRing<4096>>",
                "reliable",
                "positions, sessions, store",
            ),
            _ => ("ww_stream::batch::Plain", "plain", "open or not"),
        };
        let (state, kind, keeps) = match stream.batched {
            Some(batching) => {
                let item = self.ty(stream.ty, false)?;
                let item = match (batching, stream.batch_time_ty()) {
                    (Batching::Untimed, _) => item,
                    // the item's time as the model has it, `batched(time = ..)` or Timed's default (API-61)
                    (_, Some(tm)) => {
                        format!("ww_stream::batch::Timed<{item}, {}>", self.ty(tm, false)?)
                    }
                    _ => format!("ww_stream::batch::Timed<{item}>"),
                };
                (
                    // items per batch: the device's choice, the host doesn't know it
                    format!("ww_stream::batch::Batched<{delivery_state}, {item}, {DEFAULT_BATCH}>"),
                    format!("batched {kind}"),
                    format!(
                        "{keeps}, batches of its items; `Batched::new(.., ww_stream::batch::DEFAULT_POLICY)`"
                    ),
                )
            }
            None => (
                delivery_state.to_string(),
                kind.to_string(),
                keeps.to_string(),
            ),
        };
        if stream.delivery != Delivery::Plain {
            self.positioned = true;
        }
        let body = if index_len == 0 {
            writeln!(
                self.fields,
                "/// State of the {kind} stream `{name}` ({keeps})\n\
                 pub {name}_stream: {state},",
            )?;
            format!("&mut self.{name}_stream")
        } else {
            writeln!(
                self.fields,
                "// TODO: one {state} per index of `{name}`\n// pub {name}_stream: [{state}; N],"
            )?;
            format!(
                "todo!(\"stream state of {} for index {{_index_chain:?}}\")",
                item.ident
            )
        };
        writeln!(
            self.handlers,
            "/// State of `{}`: generated code opens, resumes, closes it and feeds it the host's \
             acknowledgements; producers send through it.\n\
             {maybe_async}fn stream_{name}(&mut self, {idx}) -> &mut {state} {{\n\
             {body}\n\
             }}\n",
            item.ident
        )?;
        Ok(())
    }

    /// Flow control state accessor of a sink, generated code keeps the state up to date through it.
    fn flow(
        &mut self,
        item: &ApiItemOwned,
        name: &str,
        index_len: usize,
        flow: FlowControl,
    ) -> Result<()> {
        match flow {
            FlowControl::Credit => {
                let idx = index_chain_arg(index_len);
                let state = "ww_stream::sink::SinkCredit";
                let body = if index_len == 0 {
                    writeln!(
                        self.fields,
                        "/// Credit sink state of `{name}`: how much the device can buffer, `free()` it after use
                         pub {name}_credit: {state},",
                    )?;
                    format!("&mut self.{name}_credit")
                } else {
                    writeln!(
                        self.fields,
                        "// TODO: one {state} per index of `{name}`
// pub {name}_credit: [{state}; N],"
                    )?;
                    format!(
                        "todo!(\"credit state of {} for index {{_index_chain:?}}\")",
                        item.ident
                    )
                };
                writeln!(
                    self.handlers,
                    "/// Credit state of `{}`: generated code opens and closes it, feeds it the host's writes and queries and sends its acknowledgements, see docs/nomicon/sink_credit.md.
                     fn credit_{name}(&mut self, {idx}) -> &mut {state} {{
                     {body}
                     }}
",
                    item.ident
                )?;
            }
        }
        Ok(())
    }

    fn docs(&mut self, item: &ApiItemOwned) -> Result<()> {
        for line in &item.docs {
            writeln!(self.handlers, "///{}", doc_line(line))?;
        }
        Ok(())
    }

    fn ty(&self, ty: &TypeOwned, alloc: bool) -> Result<String> {
        Ok(ty_def(self.api_bundle, ty, alloc, TyPos::Arg)?.to_string())
    }

    /// `, D` of the device's common-error detail type (API-80), or nothing without one.
    fn detail_arg(&self) -> String {
        self.api_bundle.detail_arg().to_string()
    }

    /// What a method's or stream function's handler returns inside `RpcResult` (STD-16): `Result<T,
    /// wire_weaver::Error<'_, E>>` for an item declared `-> Result<T, E>`, the type itself otherwise (such a
    /// handler can also return `Result<T, CommonError<'_>>`), `()` without one.
    fn handler_result_ty(&self, return_ty: Option<&TypeOwned>) -> Result<String> {
        let Some(ty) = return_ty else {
            return Ok("()".into());
        };
        Ok(match ty.get_in_line(self.api_bundle)? {
            TypeOwned::Result { ok_ty, err_ty } => format!(
                "Result<{}, wire_weaver::Error<'_, {}{}>>",
                self.ty(ok_ty, !self.no_alloc)?,
                self.ty(err_ty, !self.no_alloc)?,
                self.detail_arg()
            ),
            _ => self.ty(ty, !self.no_alloc)?,
        })
    }

    /// `&self` for the method handler or getter of the current item if `receiver_model` makes it shared, else
    /// `&mut self`; only methods and readable properties call it.
    fn receiver(&self) -> &'static str {
        if self.receiver_model.is_shared(&self.current) {
            "&self"
        } else {
            "&mut self"
        }
    }

    /// `async ` for the handlers of the current item if `handler_model` (or `use_async`) makes them async.
    fn maybe_async(&self) -> &'static str {
        match self.handler_model.pick(&self.current, self.use_async) {
            HandlerKind::Async => "async ",
            HandlerKind::Sync => "",
        }
    }
}

/// `crate_name`, its modules to `trait_name` ([CodegenBundle::trait_module], empty at the crate root) and
/// `trait_name` itself, joined by `sep`: `" :: "` for a `ww_codegen!` call, `"::"` for a comment (EVO-37, TOOL-32).
fn root_crate_path(crate_name: &str, modules: &[String], trait_name: &str, sep: &str) -> String {
    std::iter::once(crate_name)
        .chain(modules.iter().map(String::as_str))
        .chain(std::iter::once(trait_name))
        .collect::<Vec<_>>()
        .join(sep)
}

fn index_chain_arg(len: usize) -> String {
    if len == 0 {
        String::new()
    } else {
        format!("_index_chain: [ww_client_server::ResourceIndex; {len}], ")
    }
}

fn doc_line(line: &str) -> String {
    if line.is_empty() || line.starts_with(' ') {
        line.to_string()
    } else {
        format!(" {line}")
    }
}

/// Items per batch the scaffold writes into a batched stream's state, `ww_stream::batch::DEFAULT_BATCH` (this crate
/// doesn't depend on `ww_stream`).
pub(crate) const DEFAULT_BATCH: usize = 32;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::CratePaths;
    use std::path::Path;

    fn config(observe_cells: &[&str]) -> ServerScaffoldConfig {
        ServerScaffoldConfig {
            server_struct: "Server".into(),
            no_alloc: true,
            use_async: true,
            handler_model: String::new(),
            receiver_model: String::new(),
            method_model: String::new(),
            property_model: String::new(),
            const_model: String::new(),
            medium: None,
            omit: vec![],
            not_observed: vec![],
            observe_cells: observe_cells.iter().map(|s| s.to_string()).collect(),
            observe_samples: true,
            holds: true,
            lock: false,
            introspect: String::new(),
            introspect_compression: String::new(),
        }
    }

    /// A level with a declaration (SRV-122) brings the table of armed levels, the gate and a driver for its steps, also
    /// without the trait `Arming`; an API without a declaration gets none of it.
    #[test]
    fn lifecycle_accessors() {
        let load = |api: &str, root: &str, holds: bool| {
            let crate_path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests")
                .join(api);
            let bundle = crate::load(&crate_path, Some(root.into()), false).unwrap();
            let config = ServerScaffoldConfig {
                holds,
                ..config(&[])
            };
            gen_server_scaffold(&bundle, &config, &CratePaths::default()).unwrap()
        };
        let without = load("lifecycle_api", "Bench", false);
        assert!(without.contains("holds = false,"), "{without}");
        for absent in ["ARMS", "lifecycle_gate", "motor_steps"] {
            assert!(!without.contains(absent), "{absent}: {without}");
        }
        let code = load("lifecycle_api", "Bench", true);
        for expected in [
            "pub static ARMS: ww_device::arming::Arms<{ api_impl::PLACES }>",
            "fn lifecycle_gate(&self) -> &wire_weaver::lifecycle::Gate {\nARMS.gate()",
            "is for the level's steps or the safe value's handler to stop.",
            "pub motor_steps: MotorSteps,",
            "fn motor_lifecycle(&mut self) -> &mut MotorSteps {\n&mut self.motor_steps",
            "impl wire_weaver::lifecycle::Lifecycle for MotorSteps {",
        ] {
            assert!(code.contains(expected), "{expected}: {code}");
        }
        // the supply has a declaration and no steps
        assert!(!code.contains("supply_lifecycle"), "{code}");
        assert!(!code.contains("holds ="), "{code}");
        syn::parse_file(&code).unwrap();
        let without = load("properties_api", "Properties", true);
        assert!(!without.contains("lifecycle"), "{without}");
    }

    /// The lock of the device (CBUS-26) only on demand: a firmware starts it, and says what time it is.
    #[test]
    fn lock_of_the_device() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/chorus_node_api");
        let root = Some("locked_board::LockedBoard".into());
        let bundle = crate::load(&crate_path, root, false).unwrap();
        let code = |lock| {
            let config = ServerScaffoldConfig {
                lock,
                ..config(&[])
            };
            gen_server_scaffold(&bundle, &config, &CratePaths::default()).unwrap()
        };
        let without = code(false);
        for absent in ["LOCK", "node_lock", "lock ="] {
            assert!(!without.contains(absent), "{absent}: {without}");
        }
        let with = code(true);
        for expected in [
            "pub static LOCK: wire_weaver::lock::NodeLock",
            "fn node_lock(&self) -> &wire_weaver::lock::NodeLock {",
            "lock = true,",
        ] {
            assert!(with.contains(expected), "{expected}: {with}");
        }
        syn::parse_file(&with).unwrap();
    }

    /// `introspect` and `introspect_compression` (INT-16) go into the `ww_codegen!` call, left out when empty.
    #[test]
    fn introspect() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/properties_api");
        let bundle = crate::load(&crate_path, Some("Properties".into()), false).unwrap();
        let compressed = ServerScaffoldConfig {
            introspect: "with_docs".into(),
            introspect_compression: "lz4".into(),
            ..config(&[])
        };
        let code = gen_server_scaffold(&bundle, &compressed, &CratePaths::default()).unwrap();
        assert!(
            code.contains("introspect = \"with_docs\",\nintrospect_compression = \"lz4\",\n);"),
            "{code}"
        );
        let plain = gen_server_scaffold(&bundle, &config(&[]), &CratePaths::default()).unwrap();
        assert!(!plain.contains("introspect"), "{plain}");
    }

    /// The scaffold says where the API's wire version lives (EVO-31), or how to declare it when there is none.
    #[test]
    fn wire_version_note() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/properties_api");
        let mut bundle = crate::load(&crate_path, Some("Properties".into()), false).unwrap();
        let code = gen_server_scaffold(&bundle, &config(&[]), &CratePaths::default()).unwrap();
        assert!(
            code.contains(
                "// Wire version of the API: `w1.0`, `[package.metadata.wire_weaver] wire` in"
            ),
            "{code}"
        );
        assert!(!code.contains("design line"), "{code}");
        // a new API starts on w0, the design line (EVO-41)
        bundle.wire = None;
        let code = gen_server_scaffold(&bundle, &config(&[]), &CratePaths::default()).unwrap();
        assert!(
            code.contains(
                "// [package.metadata.wire_weaver]\n// wire = \"w0.0\"\n// w0 is the design line: breaks are \
                 accepted, `ww api save` keeps a preliminary snapshot\n// that saving again replaces, and `#[since]` \
                 is refused. Move to w1.0 at the first release.\n// Breaks are free for calls only"
            ),
            "{code}"
        );
        bundle.wire = Some(ww_version::WireVersion::new(0, 2));
        let code = gen_server_scaffold(&bundle, &config(&[]), &CratePaths::default()).unwrap();
        assert!(
            code.contains("`w0.2`, `[package.metadata.wire_weaver] wire` in properties_api's Cargo.toml.\n// w0 is the design line"),
            "{code}"
        );
    }

    /// A crate with several roots (EVO-37): the printed invocation and headers name the root by its module path,
    /// not a bare trait name that doesn't compile, and the wire version note points at the `roots` table
    /// (TOOL-32).
    #[test]
    fn several_roots() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/multi_root_api");
        let (bundle, _hints, _unreasoned, crate_paths) =
            crate::load_with_hints(&crate_path, Some("wire_v2::Thermo".into()), false).unwrap();
        let code = gen_server_scaffold(&bundle, &config(&[]), &crate_paths).unwrap();
        assert!(
            code.contains("// Server scaffold for `multi_root_api::wire_v2::Thermo`,"),
            "{code}"
        );
        assert!(
            code.contains(
                "// Wire version of the API root `wire_v2::Thermo`: `w2.1`, \
                 `[package.metadata.wire_weaver.roots]` in multi_root_api's Cargo.toml (EVO-37).\n"
            ),
            "{code}"
        );
        assert!(
            code.contains("multi_root_api :: wire_v2 :: Thermo for super::Server,"),
            "{code}"
        );
        assert!(
            code.contains("// ---- multi_root_api::common::Channel at channel ----"),
            "{code}"
        );
    }

    /// Unit types are written as API crates write them, through `ww_si`'s re-exports of `exact_units`, which a
    /// server doesn't depend on.
    #[test]
    fn units_through_ww_si() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/quantities_api");
        let (bundle, _hints, _unreasoned, crate_paths) =
            crate::load_with_hints(&crate_path, None, false).unwrap();
        let code = gen_server_scaffold(&bundle, &config(&[]), &crate_paths).unwrap();
        // `quote!` output before rustfmt
        let code = code.replace(' ', "");
        // doc comments may name the crate
        assert!(!code.contains("exact_units::"), "{code}");
        assert!(code.contains("ww_si::Fixed<ww_si::units::"), "{code}");
        assert!(code.contains("ww_si::prefix::Milli"), "{code}");
        assert!(code.contains("ww_si::Unbounded"), "{code}");
    }

    /// A struct whose source declares no lifetime is named without one, also when its fields are owned bounded
    /// lists and strings (`ArrayVec`, `ArrayString`), which are a `MaxLen<Vec<T>, N>` and a `MaxLen<String, N>` in
    /// the API model like their borrowed forms.
    #[test]
    fn owned_bounded_fields_name_no_lifetime() {
        let crate_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/array_vec_api");
        let (bundle, _hints, _unreasoned, crate_paths) =
            crate::load_with_hints(&crate_path, None, false).unwrap();
        for no_alloc in [true, false] {
            let config = ServerScaffoldConfig {
                no_alloc,
                ..config(&[])
            };
            let code = gen_server_scaffold(&bundle, &config, &crate_paths).unwrap();
            // `quote!` output before rustfmt
            let code = code.replace(' ', "");
            assert!(code.contains("_layer:array_vec_api::Layer,"), "{code}");
            assert!(code.contains("RpcResult<array_vec_api::Layer>"), "{code}");
            assert!(!code.contains("LayerOwned"), "{code}");
        }
    }

    /// `handler_model` (SRV-21): each item's handlers are `async fn` or `fn` as the model says, the rest follow
    /// `use_async`, and the model goes into the `ww_codegen!` call.
    #[test]
    fn handler_model() {
        let crate_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/observe_api");
        let bundle = crate::load(&crate_path, Some("Observe".into()), false).unwrap();
        let mixed = ServerScaffoldConfig {
            handler_model: "temp|motor.speed=async, _=sync".into(),
            ..config(&[])
        };
        let code = gen_server_scaffold(&bundle, &mixed, &CratePaths::default()).unwrap();
        for expected in [
            "async fn get_temp(",
            "async fn get_motor_speed(",
            "\nfn get_motor_current(",
            "\nfn get_label(",
            "\nfn set_temp(",
            "handler_model = \"temp|motor.speed=async, _=sync\",",
        ] {
            assert!(code.contains(expected), "{expected}\n{code}");
        }
        // without a model everything follows use_async
        let code = gen_server_scaffold(&bundle, &config(&[]), &CratePaths::default()).unwrap();
        assert!(code.contains("async fn get_motor_current(") && !code.contains("handler_model"));

        // an item in an array of levels is matched as codegen matches it, without `[]`
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/dispatch_golden_api");
        let bundle = crate::load(&crate_path, None, false).unwrap();
        let in_array = ServerScaffoldConfig {
            handler_model: "channel.pulse=async, _=sync".into(),
            ..config(&[])
        };
        let code = gen_server_scaffold(&bundle, &in_array, &CratePaths::default()).unwrap();
        assert!(code.contains("async fn channel_pulse("), "{code}");
    }

    /// `receiver_model` (SRV-65): a shared method, getter and the valid indices of the arrays they sit in take
    /// `&self`, setters, exclusive items and streams `&mut self`; a pattern naming a stream is refused.
    #[test]
    fn receiver_model() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/shared_handlers_api");
        let bundle = crate::load(&crate_path, None, false).unwrap();
        let shared = ServerScaffoldConfig {
            receiver_model: "add|counter|channel.level|flow_keys.key=shared".into(),
            ..config(&[])
        };
        let code = gen_server_scaffold(&bundle, &shared, &CratePaths::default()).unwrap();
        for expected in [
            "fn add(&self, ",
            "fn get_counter(&self, ",
            "fn set_counter(&mut self, ",
            "fn bump(&mut self, ",
            "fn events(&mut self, ",
            "fn get_channel_level(&self, ",
            "fn channel_scaled(&mut self, ",
            "fn valid_indices_root_channel(&self, ",
            // the companion's `key` answers per element of the keyed array
            "fn valid_indices_root_flow(&self, ",
            "fn get_flow_key(&self, ",
            "fn flow_index_of(&mut self, ",
            "receiver_model = \"add|counter|channel.level|flow_keys.key=shared\",",
        ] {
            assert!(code.contains(expected), "{expected}\n{code}");
        }
        let code = gen_server_scaffold(&bundle, &config(&[]), &CratePaths::default()).unwrap();
        assert!(!code.contains("&self") && !code.contains("receiver_model"));
        let stream = ServerScaffoldConfig {
            receiver_model: "events=shared".into(),
            ..config(&[])
        };
        let e = gen_server_scaffold(&bundle, &stream, &CratePaths::default()).unwrap_err();
        assert!(e.to_string().contains("`events`"), "{e}");
    }

    /// SRV-57: the setter stub of an observed `get_set` property says the generated code marks it changed, a
    /// property without `+observe` has no such note.
    #[test]
    fn observed_setter_note() {
        let crate_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/observe_api");
        let bundle = crate::load(&crate_path, Some("Observe".into()), false).unwrap();
        let code = gen_server_scaffold(&bundle, &config(&[]), &CratePaths::default()).unwrap();
        assert!(
            code.contains("// observers get it after `SetResult::Set`: the generated code calls `mark_changed_gain()`"),
            "{code}"
        );
        assert!(!code.contains("mark_changed_plain"), "{code}");
    }

    /// `no_alloc = false` (API-21): handlers take and give owned types, as the generated server calls them.
    #[test]
    fn alloc() {
        let alloc = ServerScaffoldConfig {
            no_alloc: false,
            ..config(&[])
        };
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/properties_api");
        let bundle = crate::load(&crate_path, Some("Properties".into()), false).unwrap();
        let code = gen_server_scaffold(&bundle, &alloc, &CratePaths::default()).unwrap();
        for expected in [
            "_value: properties_api :: CustomOwned)",
            "GetResult<properties_api :: CustomOwned, CommonError<'_>>",
            "no_alloc = false",
        ] {
            assert!(code.contains(expected), "{expected}\n{code}");
        }
        let crate_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/methods_api");
        let bundle = crate::load(&crate_path, Some("Methods".into()), false).unwrap();
        let code = gen_server_scaffold(&bundle, &alloc, &CratePaths::default()).unwrap();
        for expected in [
            "_u: methods_api :: UserDefinedOwned",
            "RpcResult<methods_api :: UserDefinedOwned>",
            "RpcResult<Result<(), wire_weaver::Error<'_, methods_api :: ListedError>>>",
        ] {
            assert!(code.contains(expected), "{expected}\n{code}");
        }
        assert!(
            !code.contains("UserDefined <") && !code.contains("ListedError <"),
            "{code}"
        );
    }

    /// `--no-observe-samples` (SRV-56): the argument in `ww_codegen!`, none of what batches need, and cells are a
    /// contradiction.
    #[test]
    fn no_observe_samples() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/observe_batched_api");
        let bundle = crate::load(&crate_path, Some("ObserveBatched".into()), false).unwrap();
        let none = ServerScaffoldConfig {
            observe_samples: false,
            ..config(&[])
        };
        let code = gen_server_scaffold(&bundle, &none, &CratePaths::default()).unwrap();
        assert!(code.contains("observe_samples = false,"), "{code}");
        assert!(
            code.contains("pub observe: api_impl::ObserveState,"),
            "{code}"
        );
        assert!(code.contains("fn get_current"), "{code}");
        for absent in ["observe_batch =", "ObserveBatches", "samplers"] {
            assert!(!code.contains(absent), "{absent}\n{code}");
        }
        let cells = ServerScaffoldConfig {
            observe_samples: false,
            ..config(&["root"])
        };
        assert!(gen_server_scaffold(&bundle, &cells, &CratePaths::default()).is_err());
    }

    /// `--not-observed` (SRV-132): the argument in `ww_codegen!`, and nothing to observe with once nothing is left. A
    /// name without an observed property is an error that lists the ones there are.
    #[test]
    fn not_observed() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/observe_gained_api");
        let bundle = crate::load(&crate_path, Some("gained::Bench".into()), false).unwrap();
        let scaffold = |names: &[&str]| {
            let config = ServerScaffoldConfig {
                not_observed: names.iter().map(|name| name.to_string()).collect(),
                ..config(&[])
            };
            gen_server_scaffold(&bundle, &config, &CratePaths::default())
        };
        let some = scaffold(&["status", "bus"]).unwrap();
        assert!(
            some.contains(r#"not_observed = ["status", "bus"],"#),
            "{some}"
        );
        assert!(some.contains("fn observe_state"), "{some}");
        let none = scaffold(&["ticks", "status", "load", "bus"]).unwrap();
        for absent in ["fn observe_state", "ObserveState", "observe_batch ="] {
            assert!(!none.contains(absent), "{absent}\n{none}");
        }
        assert!(none.contains("fn get_bus_errors"), "{none}");
        for (names, wrong) in [
            (&["speed"][..], "speed"),
            (&["bus", "bus.state"][..], "bus.state"),
            (&["stat"][..], "stat"),
        ] {
            let error = scaffold(names).unwrap_err().to_string();
            assert!(
                error.contains(&format!("not_observed \"{wrong}\"")),
                "{error}"
            );
            assert!(error.contains("\"load\""), "{error}");
        }
    }

    /// `observe_cells` (API-50): a static ring per level, its reader in `ObserveBatches::new`, the argument in
    /// `ww_codegen!`; a level without `+batched` properties is an error naming the ones there are.
    #[test]
    fn observe_cells() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/observe_batched_api");
        let bundle = crate::load(&crate_path, Some("ObserveBatched".into()), false).unwrap();
        let code =
            gen_server_scaffold(&bundle, &config(&["root"]), &CratePaths::default()).unwrap();
        for expected in [
            "pub static ROOT: api_impl::RootCells<32> = api_impl::RootCells::new();",
            "ObserveBatches::new(ww_stream::batch::DEFAULT_POLICY, ROOT.reader().unwrap())",
            "pub observe: api_impl::ObserveState<api_impl::ObserveBatches<'static>>,",
            "observe_cells = \"root\",",
        ] {
            assert!(code.contains(expected), "{expected}\n{code}");
        }
        let plain = gen_server_scaffold(&bundle, &config(&[]), &CratePaths::default()).unwrap();
        assert!(!plain.contains("observe_cells") && !plain.contains("Cells<"));
        let e = gen_server_scaffold(&bundle, &config(&["root_nope"]), &CratePaths::default())
            .unwrap_err();
        assert!(e.to_string().contains("levels: root_slow, root"), "{e}");
    }

    /// `#[staged]` properties (API-66): the server keeps the shadows and hands them out.
    #[test]
    fn staged() {
        let crate_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/staged_api");
        let bundle = crate::load(&crate_path, Some("Staged".into()), false).unwrap();
        let code = gen_server_scaffold(&bundle, &config(&[]), &CratePaths::default()).unwrap();
        for expected in [
            "pub staged: api_impl::StagedState,",
            "fn staged_state(&mut self) -> &mut api_impl::StagedState {",
        ] {
            assert!(code.contains(expected), "{expected}\n{code}");
        }
    }
}
