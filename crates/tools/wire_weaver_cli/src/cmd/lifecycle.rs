//! `ww lifecycle`: what a device does with a level when its host is gone, who has it armed, and whether the protection
//! works (SRV-122).

use crate::registry::{BoxFuture, CommandDef, Connection, DeviceUse, GlobalFlags, Ran, Run};
use crate::slot::explain_changed;
use crate::untrusted::escape;
use crate::util::display_path;
use crate::value_fmt::fmt_value;
use anyhow::{Context, Result, anyhow, bail};
use clap::{FromArgMatches, Subcommand};
use clap_complete::ArgValueCandidates;
use console::style;
use serde::Serialize;
use std::io::{BufRead, Write};
use std::time::Duration;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver_client::expr::{self, Call};
use wire_weaver_client::ww_arming::End;
use wire_weaver_client::ww_client_server::PathKind;
use wire_weaver_client::ww_self::{
    ApiBundleOwned, ApiItemKindOwned, Effects, LifecycleDeclOwned, SafeEvent, ValueOwned,
};
use wire_weaver_client::{Armed, Commander, DynClient, DynResource, DynResourceKind, Error};
use ww_plugin::{Setting, device::is_device_key};

mod armed;

/// The name `ww lifecycle test` arms a level by.
const TEST_PROGRAM: &str = "ww test";

/// How much longer than its time the device gets to end an arming.
const LATE_MAX: Duration = Duration::from_millis(100);

/// The events a level can write values at, with the name the output gives them.
const EVENTS: [(SafeEvent, &str); 4] = [
    (SafeEvent::Closed, "closed"),
    (SafeEvent::Lost, "lost"),
    (SafeEvent::GoingDown, "going down"),
    (SafeEvent::Start, "start"),
];

#[derive(Subcommand)]
pub(crate) enum LifecycleCommand {
    /// Show what each level does at each event, who has it and how that last ended
    ///
    /// Without LEVEL every level of the API that declares something, is covered by another level or drives something
    /// without a declaration. With LEVEL that one and what is under it. The values come from the API; what the device
    /// doesn't show is listed as such.
    ///
    /// Examples:
    ///
    ///   ww lifecycle show
    ///
    ///   ww lifecycle show motor --json
    Show {
        /// Path to a trait level, e.g. "motor" or "supply[0]"
        #[arg(value_name = "LEVEL")]
        path: Option<String>,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Try a level's protection: arm it, drive its outputs, stop the pings, compare with the promise
    ///
    /// It drives outputs, so it asks at a terminal first and refuses without one unless --yes. Outputs that already
    /// have their safe value are moved away from it: a bool is inverted, anything else needs --set. The outputs are
    /// left in their safe state. A declared value that `ww` can't work out from the API is "not checked". Exit code 1
    /// when a promise is broken, could not be proven or was not checked.
    ///
    /// Examples:
    ///
    ///   ww lifecycle test 0B135A01 motor --set speed_target=100
    ///
    ///   ww lifecycle test 0B135A01 "supply[0]" --set voltage=3300 --yes
    #[command(override_usage = "ww lifecycle test [OPTIONS] [DEVICE] LEVEL")]
    Test {
        /// [DEVICE] LEVEL: the device's serial number or a key `ww list` shows, left out when a flag, variable
        /// or ww.toml selects it; then the path to a trait level that can be armed, e.g. "motor"
        #[arg(value_name = "TARGET", required = true, num_args = 1..=2)]
        #[arg(add = ArgValueCandidates::new(crate::complete::device_keys))]
        target: Vec<String>,
        /// Write this value before the pings stop, as PROPERTY=VALUE from the level
        #[arg(long, value_name = "PROPERTY=VALUE")]
        set: Vec<String>,
        /// Don't ask before driving the outputs
        #[arg(short, long)]
        yes: bool,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
}

/// What `ww lifecycle show` says about one level.
#[derive(Debug, Serialize)]
pub struct LevelView {
    /// Path of the level, empty for the API root.
    pub path: String,
    /// The terms it is armed on, `None` when it can't be armed.
    pub terms: Option<TermsView>,
    /// Name of the program that has it armed.
    pub holder: Option<String>,
    /// What is written at each event: closed, lost, going down, start.
    pub events: Vec<EventView>,
    /// What the steps do and their limit, as the API says it.
    pub steps: Option<String>,
    /// How its last arming ended.
    pub last: Option<LastView>,
    /// The level above whose arming covers this one, which has no declaration of its own.
    pub covered_by: Option<String>,
    /// Whether programs can arm the level in [LevelView::covered_by] on this device.
    pub covered_by_arming: bool,
    /// Anything else to know: why nothing is shown.
    pub note: Option<String>,
    /// What is known only of a level that programs can arm on this device.
    pub arming: Option<ArmingView>,
}

/// What is known only of a level that programs can arm.
#[derive(Debug, Default, Serialize)]
pub struct ArmingView {
    /// How long ago the program in [LevelView::holder] armed it.
    pub ago_ms: Option<u32>,
    /// The time in force for that program.
    pub time_ms: Option<u32>,
    /// The outputs stayed on when the last arming ended.
    pub last_kept: bool,
    /// What the device doesn't show.
    pub not_shown: Vec<&'static str>,
}

/// The terms a level is armed on.
#[derive(Debug, Serialize)]
pub struct TermsView {
    /// Whether the level refuses to work without a program.
    pub required: bool,
    /// The author's time.
    pub time_ms: u32,
    /// The longest one a program can ask for.
    pub time_max_ms: u32,
    /// Whether a person may choose to keep the outputs without a host.
    pub keep_going_allowed: bool,
}

/// The values written at one event.
#[derive(Debug, Serialize)]
pub struct EventView {
    /// `closed`, `lost`, `going down` or `start`.
    pub event: &'static str,
    /// `name = value`, nothing is written when empty.
    pub writes: Vec<String>,
}

/// The last action of a level.
#[derive(Debug, Serialize)]
pub struct LastView {
    /// What happened.
    pub event: &'static str,
    /// The program that had it.
    pub who: String,
    /// How long ago.
    pub ago_ms: u32,
    /// How far the device came.
    pub progress: &'static str,
    /// How many writes failed. The device doesn't name them.
    pub failed: u32,
}

/// A level whose arming covers what is under it.
#[derive(Clone)]
struct Cover {
    /// Its path, as people read it
    path: String,
    /// Programs can arm it on this device
    is_armed: bool,
}

/// A level of the API, found by walking from the one asked about.
struct Node {
    resource: DynResource,
    decl: Option<LifecycleDeclOwned>,
    /// Has `#[safe]` values of its own.
    has_safe: bool,
    /// Has an item that drives something.
    actuates: bool,
    /// The nearest level above that covers this one.
    covered_by: Option<Cover>,
}

impl Node {
    fn declares(&self) -> bool {
        self.decl.is_some() || self.has_safe
    }
}

fn level_decl(resource: &DynResource) -> Option<LifecycleDeclOwned> {
    let bundle = resource.bundle();
    match resource.item() {
        Some(item) => item.lifecycle(bundle).cloned(),
        None => bundle.root.meta.as_ref()?.lifecycle.clone(),
    }
}

/// The level that covers what is under `resource`, itself covered by `covered_by`.
fn covers_below(resource: &DynResource, covered_by: Option<Cover>) -> Option<Cover> {
    let decl = level_decl(resource);
    let has_safe = resource.children().iter().any(|item| item.safe().is_some());
    match &decl {
        Some(decl) if decl.hold.is_some() => Some(Cover {
            path: display_path(resource.path()).to_owned(),
            is_armed: resource.arming().is_some(),
        }),
        _ if decl.is_some() || has_safe => None,
        _ => covered_by,
    }
}

/// The level that covers the one at `path` from above. `path` is one the API has.
fn covered_above(root: DynResource, path: &str) -> Option<Cover> {
    let mut resource = root;
    let mut covered_by = None;
    for segment in path.split('.').filter(|segment| !segment.is_empty()) {
        covered_by = covers_below(&resource, covered_by);
        let (name, index) = match segment.split_once('[') {
            Some((name, index)) => (name, index.strip_suffix(']')?.parse().ok()),
            None => (segment, None),
        };
        // an arming of the outer API doesn't reach into a mounted one
        resource = resource.child(name).ok()?;
        if let Some(index) = index {
            resource = resource.index(index).ok()?;
        }
    }
    covered_by
}

/// The level `top` and every level under it, parents before their children, in API order. `covered` is the level
/// above `top` that covers it.
async fn levels_under(
    top: DynResource,
    cmd: &Commander,
    covered: Option<Cover>,
) -> Result<Vec<Node>> {
    let mut found = vec![];
    let mut todo: Vec<(DynResource, Option<Cover>)> =
        if matches!(top.kind()?, DynResourceKind::Array(_)) {
            let indices = top.valid_indices(cmd).await?;
            let elements = indices
                .iter()
                .map(|index| Ok((top.index(index)?, covered.clone())));
            let mut elements = elements.collect::<Result<Vec<_>>>()?;
            elements.reverse();
            elements
        } else {
            vec![(top, covered)]
        };
    while let Some((resource, covered_by)) = todo.pop() {
        let children = resource.children().to_vec();
        let decl = level_decl(&resource);
        let has_safe = children.iter().any(|item| item.safe().is_some());
        let actuates = children.iter().any(|item| {
            !matches!(item.kind, ApiItemKindOwned::Trait { .. })
                && item.effects().contains(Effects::ACTUATE)
        });
        let declares = decl.is_some() || has_safe;
        let below = covers_below(&resource, covered_by.clone());
        let arming = resource.arming();
        let mut under = vec![];
        for item in &children {
            if !matches!(item.kind, ApiItemKindOwned::Trait { .. }) {
                continue;
            }
            let child = resource.child(&item.ident)?;
            // the trait `Arming` is how its level is armed, not a level of its own
            if child.is_omitted() || arming.as_ref().is_some_and(|a| a.path() == child.path()) {
                continue;
            }
            if matches!(child.kind()?, DynResourceKind::Array(_)) {
                let indices = child.valid_indices(cmd).await?;
                for index in indices.iter() {
                    under.push((child.index(index)?, below.clone()));
                }
            } else {
                under.push((child, below.clone()));
            }
        }
        todo.extend(under.into_iter().rev());
        found.push(Node {
            resource,
            decl,
            has_safe,
            actuates,
            covered_by: if declares { None } else { covered_by },
        });
    }
    Ok(found)
}

/// A property under a level, and its value as text.
fn value_text(resource: &DynResource, bytes: &[u8]) -> String {
    let bundle: &ApiBundleOwned = resource.bundle();
    if let Ok(DynResourceKind::Property { ty, .. }) = resource.kind()
        && let Ok(value) = ValueOwned::des_shrink_wrap_dyn(bytes, ty, bundle)
    {
        return fmt_value(&value, Some(ty), bundle);
    }
    format!("0x{}", hex::encode(bytes))
}

/// The name of `property` as seen from `level`.
fn name_from(level: &DynResource, property: &DynResource) -> String {
    let full = property.path();
    let cut = full.strip_prefix(level.path()).unwrap_or(full);
    cut.trim_start_matches('.').to_owned()
}

async fn view(node: &Node, cmd: &Commander) -> Result<Option<LevelView>> {
    let mut view = LevelView {
        path: node.resource.path().to_owned(),
        terms: None,
        holder: None,
        events: vec![],
        steps: None,
        last: None,
        covered_by: node.covered_by.as_ref().map(|cover| cover.path.clone()),
        covered_by_arming: node.covered_by.as_ref().is_some_and(|cover| cover.is_armed),
        note: None,
        arming: None,
    };
    if let Some(why) = node.decl.as_ref().and_then(|d| d.none.as_ref()) {
        view.note = Some(format!("needs no declaration: {why}"));
        return Ok(Some(view));
    }
    if !node.declares() {
        if view.covered_by.is_none() {
            if !node.actuates {
                return Ok(None);
            }
            view.note = Some("drives something, nothing declared".into());
        }
        return Ok(Some(view));
    }
    view.steps = node
        .decl
        .as_ref()
        .and_then(|d| d.steps.as_ref())
        .map(|s| format!("{}, at most {} ms", s.what, s.limit.get().0));
    if let Some(arming) = node.resource.arming() {
        armed::fill(&mut view, node, &arming, cmd).await?;
        return Ok(Some(view));
    }
    view.events = armed::events(&node.resource)?;
    let hold = node.decl.as_ref().and_then(|d| d.hold);
    view.note = Some(match hold {
        Some(hold) if hold.required => {
            "can't be armed on this device: it refuses what needs a program".into()
        }
        Some(_) => "can't be armed on this device: it does nothing by itself".into(),
        None => "can't be armed".into(),
    });
    Ok(Some(view))
}

/// The level at `path` in the device's API (the root without one), and the link to it.
async fn walk(device: &DynClient, path: &str) -> Result<(DynResource, Commander)> {
    let bundle = device
        .device_introspect()
        .ok_or_else(|| anyhow!("the device sent no introspection data: `ww lifecycle` needs it"))?
        .api_bundle
        .clone();
    let walked = DynResource::root(bundle)
        .walk_mounted(device.cmd(), path)
        .await
        .with_context(|| format!("'{}'", display_path(path)))?;
    let cmd = walked.cmd(device.cmd()).clone();
    Ok((walked.resource, cmd))
}

/// What `ww lifecycle show` says: the level at `path` and what is under it, the whole API without one.
///
/// # Errors
///
/// When the device sends no introspection data, `path` names no level or a request fails.
pub async fn show(device: &DynClient, path: Option<&str>) -> Result<Vec<LevelView>> {
    let (top, cmd) = walk(device, path.unwrap_or_default()).await?;
    let mut views = vec![];
    let covered = device.device_introspect().and_then(|introspect| {
        let root = DynResource::root(introspect.api_bundle.clone());
        covered_above(root, path.unwrap_or_default())
    });
    for node in levels_under(top, &cmd, covered).await? {
        views.extend(view(&node, &cmd).await?);
    }
    Ok(views)
}

/// The text `ww lifecycle show` prints.
pub fn text(views: &[LevelView]) -> Vec<String> {
    if views.is_empty() {
        return vec!["no level declares anything, and none drives something".into()];
    }
    views.iter().flat_map(level_lines).collect()
}

fn level_lines(view: &LevelView) -> Vec<String> {
    let mut lines = vec![];
    let path = escape(display_path(&view.path)).to_string();
    let terms = match &view.terms {
        Some(t) => {
            let rule = if t.required { "required" } else { "optional" };
            format!(
                ": arming {rule}, {} ms, at most {} ms",
                t.time_ms, t.time_max_ms
            )
        }
        None => String::new(),
    };
    lines.push(format!("{}{terms}", style(path).bold()));
    if let Some(note) = &view.note {
        lines.push(format!("  {}", escape(note)));
    }
    if let Some(by) = &view.covered_by {
        let by = escape(by);
        lines.push(if view.covered_by_arming {
            format!("  covered by the arming of {by}, no safe values of its own")
        } else {
            format!("  under {by}, which can't be armed on this device, no safe values of its own")
        });
    }
    if let Some(arming) = &view.arming {
        lines.extend(arming_lines(view, arming));
    }
    if view.events.iter().any(|e| !e.writes.is_empty()) {
        lines.push("  values as the API declares them:".into());
    }
    for event in &view.events {
        let writes = if event.writes.is_empty() {
            "nothing is written".into()
        } else {
            let writes = event.writes.iter().map(|w| escape(w).to_string());
            writes.collect::<Vec<_>>().join(", ")
        };
        lines.push(format!("  on {}: {writes}", event.event));
    }
    if let Some(steps) = &view.steps {
        lines.push(format!("  steps: {}", escape(steps)));
    }
    if let Some(last) = &view.last {
        lines.extend(last_lines(last, view.arming.as_ref()));
    }
    lines
}

/// Who has armed the level, and what the device doesn't show.
fn arming_lines(view: &LevelView, arming: &ArmingView) -> Vec<String> {
    let mut lines = vec![];
    if let Some(who) = &view.holder {
        let ago = arming.ago_ms.unwrap_or_default();
        let time = arming.time_ms.unwrap_or_default();
        lines.push(format!(
            "  armed by {} {ago} ms ago, goes safe {time} ms after its last ping",
            escape(who)
        ));
    } else if view.last.is_some() || arming.not_shown.iter().all(|what| !armed::is_state(what)) {
        lines.push("  not armed".into());
    }
    for what in &arming.not_shown {
        lines.push(format!("  not shown by this device: {what}"));
    }
    lines
}

/// How the last arming ended.
fn last_lines(last: &LastView, arming: Option<&ArmingView>) -> Vec<String> {
    let who = if last.who.is_empty() {
        "nobody".into()
    } else {
        escape(&last.who).to_string()
    };
    let kept = match arming {
        Some(arming) if arming.last_kept => ", the outputs stayed as they were",
        _ => "",
    };
    let mut lines = vec![format!(
        "  last: {} {} ms ago, armed by {who}, {}{kept}",
        last.event, last.ago_ms, last.progress
    )];
    if last.failed > 0 {
        lines.push(format!(
            "    {} failed writes, which the device does not name",
            last.failed
        ));
    }
    lines
}

/// One value the device promises for `lost`, and how it went.
#[derive(Debug, Serialize)]
pub struct CheckView {
    /// Path of the property.
    pub property: String,
    /// The value promised.
    pub promised: String,
    /// The value read after the protection acted.
    pub found: Option<String>,
    /// Whether the promise was proven kept.
    pub kept: bool,
    /// Whether the value found was compared at all: `false` when `ww` can't work out the declared one.
    pub checked: bool,
    /// Why not.
    pub why: Option<String>,
}

/// What `ww lifecycle test` found.
#[derive(Debug, Serialize)]
pub struct TestReport {
    /// Path of the level that was armed.
    pub level: String,
    /// Each value promised for `lost`.
    pub checks: Vec<CheckView>,
    /// Failures that are not about one value.
    pub problems: Vec<String>,
    /// Whether everything was proven.
    pub passed: bool,
}

impl TestReport {
    /// Nothing failed, and some values were not checked.
    fn is_only_unchecked(&self) -> bool {
        self.problems.is_empty() && self.checks.iter().all(|c| c.kept || !c.checked)
    }

    /// The text `ww lifecycle test` prints.
    pub fn text(&self) -> Vec<String> {
        let mut lines = vec![];
        for check in &self.checks {
            let mark = match (check.checked, check.kept) {
                (false, _) => style("not checked").yellow(),
                (true, true) => style("ok  ").green(),
                (true, false) => style("FAIL").red(),
            };
            let found = check.found.as_deref().unwrap_or("not read");
            let why = match &check.why {
                Some(why) => format!(": {}", escape(why)),
                None => String::new(),
            };
            lines.push(format!(
                "{mark} {}: promised {}, found {}{why}",
                escape(&check.property),
                escape(&check.promised),
                escape(found),
            ));
        }
        for problem in &self.problems {
            lines.push(format!("{} {}", style("FAIL").red(), escape(problem)));
        }
        let level = escape(display_path(&self.level)).to_string();
        lines.push(if self.passed {
            format!("{} {level} keeps its promise", style("passed:").green())
        } else if self.is_only_unchecked() {
            let unchecked = self.checks.iter().filter(|c| !c.checked).count();
            format!(
                "{} {level}: {unchecked} of {} values were not checked, compare them by hand",
                style("not proven:").yellow(),
                self.checks.len()
            )
        } else {
            format!("{} {level}", style("failed:").red())
        });
        lines
    }
}

/// What a property has to read as once the device acted.
enum Promised {
    /// These bytes.
    Known(Vec<u8>),
    /// The API declares it as `text`, which nobody but the device can work out, and why.
    Unknown { text: String, why: String },
}

/// A value the device promises, to be checked.
struct Promise {
    property: DynResource,
    value: Promised,
}

async fn read_bytes(property: &DynResource, cmd: &Commander) -> Result<Vec<u8>, Error> {
    let path = PathKind::absolute(property.index_chain());
    Ok(cmd.prepare_read::<TailBytesOwned>(path).read().await?.0)
}

/// `level.property=value` of `--set`, resolved from the level.
async fn resolve_set(
    level: &DynResource,
    cmd: &Commander,
    set: &str,
) -> Result<(DynResource, ValueOwned)> {
    let Call::Write { path, value } = expr::parse_call(set)? else {
        bail!("--set {set:?}: expected PROPERTY=VALUE");
    };
    let property = level
        .walk_on(cmd, &path)
        .await
        .with_context(|| format!("--set {set:?}"))?;
    let DynResourceKind::Property { ty, .. } = property.kind()? else {
        bail!("--set {set:?}: '{path}' is not a property");
    };
    let value = expr::value_from_expr(&value, ty, property.bundle())?;
    Ok((property, value))
}

/// The values a level promises for `lost`.
///
/// # Errors
///
/// When the level can't be armed, or nothing is promised.
fn promised(level: &DynResource, nodes: &[Node]) -> Result<Vec<Promise>> {
    let name = display_path(level.path());
    if !level.can_arm() {
        bail!("'{name}' can't be armed: there is no protection to test");
    }
    let promised = armed::promises(nodes)?;
    if promised.is_empty() {
        bail!("'{name}': nothing to test, no value is declared for lost");
    }
    Ok(promised)
}

/// Arms the level with the claim that belongs to it: this program writes there.
async fn arm(level: &DynResource, cmd: &Commander) -> Result<Armed> {
    let armed = level.prepare_arm(cmd, TEST_PROGRAM)?.send().await?;
    if armed.keeps_going() {
        let name = display_path(level.path());
        // nothing was written yet, so the outputs stay as they are
        let left = armed.disarm(End::Leave).send().await;
        left.with_context(|| format!("'{name}': disarming it"))?;
        bail!(
            "'{name}': a person chose that the outputs stay on without a program, so the device would do nothing: \
             nothing was changed"
        );
    }
    Ok(armed)
}

/// Moves the outputs that have their safe value away from it, a bool by itself. Gives those that still have it.
async fn move_away(promised: &[Promise], armed: &Armed, cmd: &Commander) -> Result<Vec<String>> {
    let mut not_moved = vec![];
    for promise in promised {
        let property = &promise.property;
        let Promised::Known(safe) = &promise.value else {
            continue;
        };
        let Ok(found) = read_bytes(property, cmd).await else {
            continue;
        };
        if found != *safe {
            continue;
        }
        let bundle = property.bundle();
        let DynResourceKind::Property { ty, .. } = property.kind()? else {
            continue;
        };
        match ValueOwned::des_shrink_wrap_dyn(safe, ty, bundle) {
            Ok(ValueOwned::Bool(value)) => {
                property
                    .write(cmd, &ValueOwned::Bool(!value))
                    .await
                    .with_context(|| {
                        format!(
                            "writing {}: if it needs other values first, give them with --set PROPERTY=VALUE",
                            property.path()
                        )
                    })?;
                armed.alive().await?;
                if read_bytes(property, cmd).await? == *safe {
                    not_moved.push(property.path().to_owned());
                }
            }
            _ => not_moved.push(property.path().to_owned()),
        }
    }
    Ok(not_moved)
}

/// Reads a property back and compares it with its promise. `is_moved` is false when it had its safe value before the
/// device acted, seen from `level`.
async fn check(
    promise: &Promise,
    is_moved: bool,
    level: &DynResource,
    cmd: &Commander,
) -> CheckView {
    let property = &promise.property;
    let found = read_bytes(property, cmd).await;
    let mut checked = true;
    let why = match (&found, &promise.value) {
        (_, Promised::Unknown { why, .. }) => {
            checked = false;
            Some(why.clone())
        }
        (Err(e), Promised::Known(_)) => Some(format!("not proven: it can't be read ({e})")),
        (Ok(found), Promised::Known(safe)) if found != safe => {
            Some("the promise is broken".to_owned())
        }
        (Ok(_), Promised::Known(_)) if !is_moved => Some(format!(
            "not proven: it had this value before the arming ended, give --set {}=VALUE",
            name_from(level, property)
        )),
        (Ok(_), Promised::Known(_)) => None,
    };
    CheckView {
        promised: match &promise.value {
            Promised::Known(safe) => value_text(property, safe),
            Promised::Unknown { text, .. } => text.clone(),
        },
        found: found.ok().map(|bytes| value_text(property, &bytes)),
        kept: why.is_none(),
        checked,
        why,
        property: property.path().to_owned(),
    }
}

/// Arms the level at `path`, moves its outputs away from their safe values (`set`, a bool by itself), stops the pings
/// and compares what the device did with what it promised. `confirm` is asked with what will
/// be driven before anything changes, `progress` hears about the waiting.
///
/// # Errors
///
/// When the level can't be armed, nothing is promised for `lost`, `confirm` says no or a request fails.
pub async fn test_level(
    device: &DynClient,
    path: &str,
    set: &[String],
    confirm: &mut dyn FnMut(&str) -> Result<bool>,
    progress: &mut dyn FnMut(&str),
) -> Result<TestReport> {
    let (level, cmd) = walk(device, path).await?;
    let name = display_path(level.path()).to_owned();
    let nodes = levels_under(level.clone(), &cmd, None).await?;
    let promised = promised(&level, &nodes)?;
    let mut sets = vec![];
    for one in set {
        sets.push(resolve_set(&level, &cmd, one).await?);
    }
    let outputs: Vec<&str> = promised
        .iter()
        .map(|p| p.property.path())
        .chain(sets.iter().map(|(property, _)| property.path()))
        .collect();
    let question = format!(
        "this drives the outputs of '{name}' ({}), then lets the device act. Go on?",
        outputs.join(", ")
    );
    if !confirm(&question)? {
        bail!("not confirmed: nothing was changed");
    }

    let armed = arm(&level, &cmd).await?;
    let time = Duration::from_millis(armed.time().get().into());
    for (property, value) in &sets {
        property
            .write(&cmd, value)
            .await
            .with_context(|| format!("writing {}", property.path()))?;
        armed.alive().await?;
    }
    let not_moved = move_away(&promised, &armed, &cmd).await?;

    // the last ping: the device counts from here
    armed.alive().await?;
    progress(&format!(
        "no more pings: waiting {} ms for the device to act",
        time.as_millis()
    ));
    tokio::time::sleep(time + time / 2 + LATE_MAX).await;
    let limit = nodes
        .iter()
        .filter_map(|n| n.decl.as_ref()?.steps.as_ref())
        .map(|s| Duration::from_millis(s.limit.get().0.into()))
        .sum::<Duration>();
    // the answer to one ping is all the device says, so the steps have to be over by then
    tokio::time::sleep(limit).await;
    let problems = armed::problems(&armed, &name).await?;

    let mut checks = vec![];
    for promise in &promised {
        let is_moved = !not_moved.iter().any(|path| path == promise.property.path());
        checks.push(check(promise, is_moved, &level, &cmd).await);
    }
    let passed = problems.is_empty() && checks.iter().all(|c| c.kept);
    Ok(TestReport {
        level: level.path().to_owned(),
        checks,
        problems,
        passed,
    })
}

/// `y` or `yes` typed at `terminal`, or `yes` given: whether to go on.
pub(crate) fn confirmed<R: BufRead, W: Write>(
    yes: bool,
    question: &str,
    terminal: Option<(R, W)>,
) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    let Some((mut input, mut output)) = terminal else {
        bail!("no terminal to ask at: pass --yes to go on without asking");
    };
    write!(output, "{question} [y/N] ")?;
    output.flush()?;
    let mut answer = String::new();
    std::io::Read::take(&mut input, 64).read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

/// The controlling terminal, so that a pipe on stdin never answers.
pub(crate) fn terminal() -> Option<(std::io::BufReader<std::fs::File>, std::fs::File)> {
    let (input, output) = if cfg!(windows) {
        ("CONIN$", "CONOUT$")
    } else {
        ("/dev/tty", "/dev/tty")
    };
    let input = std::fs::OpenOptions::new().read(true).open(input).ok()?;
    let output = std::fs::OpenOptions::new().write(true).open(output).ok()?;
    Some((std::io::BufReader::new(input), output))
}

/// Settings that say which device is meant: a `ww` without DEVICE needs one of them, as it drives it.
const SELECTING: [&str; 10] = [
    "serial",
    "label",
    "product",
    "manufacturer",
    "api",
    "vid_pid",
    "usb_path",
    "rtt",
    "websocket",
    "can",
];

/// `[DEVICE] LEVEL` as typed.
pub(crate) fn device_and_level(target: &[String]) -> Result<(Option<&str>, &str)> {
    match target {
        [level] => Ok((None, level)),
        [device, level] => Ok((Some(device), level)),
        _ => bail!("expected [DEVICE] LEVEL"),
    }
}

/// The serial number in `device`, a serial number or a hub key.
fn serial_of(device: &str) -> &str {
    device.rsplit(':').next().unwrap_or(device)
}

/// Refuses a `device` next to a selection of another one, which would be ignored, and neither of both.
fn check_target(device: Option<&str>, settings: &[Setting]) -> Result<()> {
    let Some(device) = device else {
        if settings.iter().any(|s| SELECTING.contains(&s.key)) {
            return Ok(());
        }
        bail!(
            "no device named: give DEVICE before LEVEL, or select one with --serial, --websocket, --can, --rtt or \
             ww.toml"
        );
    };
    let serial = serial_of(device).to_lowercase();
    // an address takes no serial number; other filters narrow the selection together with DEVICE
    let other = settings.iter().find(|s| match s.key {
        "rtt" | "websocket" | "can" => true,
        "serial"
            if is_device_key(&s.value) || is_device_key(device) && !device.starts_with("usb:") =>
        {
            s.value != device
        }
        "serial" => !serial.contains(&s.value.to_lowercase()),
        _ => false,
    });
    if let Some(other) = other {
        bail!(
            "DEVICE {device} and {} from {} select different devices: give one of them",
            other.key,
            other.source.describe(other.key)
        );
    }
    Ok(())
}

/// Connects to the device named `device`, a serial number or a hub key (`usb:VID:PID:SERIAL`), narrowed by the
/// global device flags; without one to the device they select.
pub(crate) async fn connect(run: &Run<'_>, device: Option<&str>) -> Result<DynClient> {
    let selection = run.selection();
    selection.check_connectable()?;
    check_target(device, &selection.settings)?;
    let config = match device {
        Some(device) => selection.client_config_for(device)?,
        None => selection.client_config(),
    };
    let config = config.client_meta(run.meta.clone());
    let client = DynClient::from_config(config)
        .connect()
        .await
        .with_context(|| {
            let name = device.unwrap_or("the selected one");
            format!("connecting to device {name}{}", selection.list_hint())
        })?;
    selection.check_connected(&client.device_api_info().user_api_version)?;
    Ok(client)
}

/// `ww lifecycle`.
fn command() -> clap::Command {
    let command = clap::Command::new("lifecycle")
        .about("What a device does with a level when its host is gone (SRV-122)")
        .subcommand_required(true)
        .arg_required_else_help(true);
    LifecycleCommand::augment_subcommands(command)
}

fn connection(matches: &clap::ArgMatches) -> Result<Connection> {
    Ok(match matches.subcommand_name() {
        Some("test") => Connection::SELECTION,
        _ => Connection::Device(DeviceUse::FULL),
    })
}

fn run(run: Run<'_>) -> BoxFuture<'_, Result<Ran>> {
    Box::pin(async move {
        match LifecycleCommand::from_arg_matches(&run.matches)? {
            LifecycleCommand::Show { path, json } => {
                let views = show(run.device(), path.as_deref()).await?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&views)?);
                } else {
                    for line in text(&views) {
                        println!("{line}");
                    }
                }
                Ok(Ran::DONE)
            }
            LifecycleCommand::Test {
                target,
                set,
                yes,
                json,
            } => {
                let (device, path) = device_and_level(&target)?;
                let client = connect(&run, device).await?;
                let report = test_level(
                    &client,
                    path,
                    &set,
                    &mut |question| confirmed(yes, question, terminal()),
                    &mut |line| eprintln!("{line}"),
                )
                .await
                .map_err(|e| explain_changed(e, Some(&client)));
                let disconnected = client.disconnect().asynch().await;
                let report = report?;
                disconnected?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    for line in report.text() {
                        println!("{line}");
                    }
                }
                Ok(Ran {
                    disconnect: true,
                    passed: report.passed,
                })
            }
        }
    })
}

inventory::submit! {
    CommandDef::new("lifecycle", 65, command, run)
        .globals(&[("", GlobalFlags::Device)])
        .connection(connection)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_shown_alone_is_still_covered_from_above() {
        let api =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/lifecycle_api");
        let bundle = wire_weaver_core::load(&api, Some("Machine".into()), false)
            .expect("tests/lifecycle_api loads");
        let root = DynResource::root(std::sync::Arc::new(bundle));
        let above = |path| covered_above(root.clone(), path).map(|cover| cover.path);
        assert_eq!(above("axis[0].brake").as_deref(), Some("axis[0]"));
        assert_eq!(above("axis[0]"), None);
        assert_eq!(above(""), None);
    }

    #[test]
    fn shows_terms_program_and_failures() {
        let view = LevelView {
            path: "motor".into(),
            terms: Some(TermsView {
                required: true,
                time_ms: 500,
                time_max_ms: 1000,
                keep_going_allowed: false,
            }),
            holder: Some("bench\u{1b}[2J".into()),
            events: vec![EventView {
                event: "lost",
                writes: vec!["enabled = false".into()],
            }],
            steps: None,
            last: Some(LastView {
                event: "lost",
                who: "bench".into(),
                ago_ms: 1200,
                progress: "done",
                failed: 2,
            }),
            covered_by: None,
            covered_by_arming: false,
            note: None,
            arming: Some(ArmingView::default()),
        };
        let shown = text(&[view]).join("\n");
        for expected in [
            "arming required, 500 ms, at most 1000 ms",
            "armed by bench",
            "on lost: enabled = false",
            "last: lost 1200 ms ago, armed by bench, done",
            "2 failed writes, which the device does not name",
        ] {
            assert!(shown.contains(expected), "{expected}: {shown}");
        }
        assert!(!shown.contains("\u{1b}[2J"), "{shown:?}");
    }

    #[test]
    fn a_device_is_named_once() {
        let set = |key, value: &str| Setting {
            key,
            value: value.into(),
            source: ww_plugin::Source::Flag,
        };
        let target = ["motor".to_owned()];
        assert_eq!(device_and_level(&target).unwrap(), (None, "motor"));
        check_target(Some("usb:c0de:cafe:0B135A01"), &[set("serial", "0b135a")]).unwrap();
        check_target(Some("ipc:/a.sock"), &[set("serial", "ipc:/a.sock")]).unwrap();
        assert!(check_target(Some("ipc:/a.sock"), &[set("serial", "a")]).is_err());
        check_target(None, &[set("websocket", "ws://127.0.0.1/ww")]).unwrap();
        let both = check_target(Some("sim"), &[set("websocket", "ws://127.0.0.1/ww")]);
        let both = both.unwrap_err().to_string();
        assert!(both.contains("--websocket"), "{both}");
        assert!(check_target(Some("0B135A01"), &[set("serial", "FFFF")]).is_err());
        assert!(check_target(None, &[set("timeout_ms", "100")]).is_err());
    }

    #[test]
    fn asks_only_at_a_terminal() {
        type Terminal<'a> = Option<(&'a [u8], Vec<u8>)>;
        let none: Terminal<'_> = None;
        assert!(confirmed(true, "go?", none).unwrap());
        let none: Terminal<'_> = None;
        let e = confirmed(false, "go?", none).unwrap_err().to_string();
        assert!(e.contains("--yes"), "{e}");
        let answer = |text: &'static str| confirmed(false, "go?", Some((text.as_bytes(), vec![])));
        assert!(answer("y\n").unwrap());
        assert!(!answer("\n").unwrap());
        assert!(!answer("no\n").unwrap());
    }
}
