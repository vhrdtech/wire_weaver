//! Which API a request into a mount slot was built for (SRV-129): what a view's facts say of its slot, the tags each
//! handle's requests carry, and what a view does once the slot refuses one.
//!
//! The facts of a view and its tags are one value ([DeviceFacts](crate::event_loop::commander::DeviceFacts)). Who
//! builds a request takes both from the same one, so the ids in it and its tag always name the same API. A handle that
//! lives on (a stream, a sink, an observed level, an armed one) keeps the tags it was opened with until a resume opens it
//! again.

use crate::Error;
use crate::api_gate::ApiGate;
use crate::client::hold::state::HoldRegistry;
use crate::client::mount::Status;
use crate::config::IntrospectBundle;
use crate::event_loop::command::Command;
use crate::event_loop::commander::{DeviceFacts, FactsCell};
use crate::event_loop::rx_dispatcher::ResponseSender;
use crate::locked::{Locked, RwLocked};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use tokio::sync::{Notify, mpsc, watch};
use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, DeserializeShrinkWrapOwned, UNib32};
use wire_weaver::ww_api::mount::{LoadCount, MountPresenceOwned};
use ww_client_server::extended::ExtendedKindOwned;
use ww_client_server::mount::{ApiTag, MOUNT_LAYERS_MAX};
use ww_client_server::{
    ErrorKindOwned, PathKind, PathKindOwned, Request, RequestKind, RequestKindOwned, RequestOwned,
    ResourceIndex,
};
use ww_self::{ApiBundleOwned, ApiItemKindOwned};

/// Staged values a view remembers by name; the ones past it are named together.
const STAGED_MAX: usize = 256;

/// The tags of the slots on the way to an API, the outermost first: none for the device's own API.
#[derive(Clone, Debug)]
pub(crate) struct MountTags {
    tags: Arc<[ApiTag]>,
    /// Every slot on the way counts its loads. Behind one that doesn't nothing is tagged: it can't open the wrapper.
    every: bool,
}

impl Default for MountTags {
    fn default() -> Self {
        MountTags {
            tags: Arc::new([]),
            every: true,
        }
    }
}

impl MountTags {
    /// The tags for the API `presence` names, in a slot of the API these are for.
    pub(crate) fn inside(&self, presence: &MountPresenceOwned) -> Self {
        let tag = match presence {
            MountPresenceOwned::Up {
                hash,
                load: Some(_),
                ..
            } if self.every && self.tags.len() < MOUNT_LAYERS_MAX => ApiTag::of_owned(hash),
            _ => None,
        };
        match tag {
            Some(tag) => MountTags {
                tags: self.tags.iter().copied().chain([tag]).collect(),
                every: true,
            },
            None => self.untagged_inside(),
        }
    }

    /// The tags for a slot whose API isn't known, or that counts no loads.
    pub(crate) fn untagged_inside(&self) -> Self {
        MountTags {
            tags: self.tags.clone(),
            every: false,
        }
    }

    /// The tags, the outermost slot's first.
    pub(crate) fn as_slice(&self) -> &[ApiTag] {
        &self.tags
    }

    /// Whether requests carry a tag of the innermost slot.
    pub(crate) fn is_tagged(&self) -> bool {
        self.every && !self.tags.is_empty()
    }

    /// Whether requests carry the same tags.
    pub(crate) fn is_same(&self, other: &MountTags) -> bool {
        self.tags == other.tags
    }

    /// `kind` with these tags around it, the outermost slot's outside. The time of a timed request stays around them.
    pub(crate) fn wrap(&self, kind: RequestKindOwned) -> RequestKindOwned {
        match kind {
            RequestKindOwned::At { t, kind } => RequestKindOwned::At {
                t,
                kind: Box::new(self.wrap(*kind)),
            },
            kind => self
                .tags
                .iter()
                .rev()
                .fold(kind, |kind, tag| kind.in_mount(*tag)),
        }
    }

    /// [Self::wrap] for a commit of what was staged in `loads`, the innermost slot's first: each slot whose tag it
    /// carries is told its load too, and refuses the commit when it counts another one by then.
    fn wrap_commit(&self, kind: RequestKindOwned, loads: &[Option<LoadCount>]) -> RequestKindOwned {
        match kind {
            RequestKindOwned::At { t, kind } => RequestKindOwned::At {
                t,
                kind: Box::new(self.wrap_commit(*kind, loads)),
            },
            kind => {
                // paired from the outside: the innermost slots may carry no tag, and are told no load
                let slots: Vec<_> = self.tags.iter().zip(loads.iter().rev()).collect();
                slots.into_iter().rev().fold(kind, |kind, (tag, load)| {
                    let kind = match load {
                        Some(load) => kind.in_load(*load),
                        None => kind,
                    };
                    kind.in_mount(*tag)
                })
            }
        }
    }
}

/// What the request `kind` does in the innermost slot it goes into: `RequestKind::innermost` for the owned form, which
/// is never nested deeper than a decoder allows. A time around the slots stays, for the caller to open.
pub(crate) fn innermost(mut kind: &RequestKindOwned) -> &RequestKindOwned {
    while let RequestKindOwned::Extended { op } = kind
        && let ExtendedKindOwned::InMount { kind: inside, .. } = &**op
    {
        // a commit names the load of its slot right inside of it
        kind = match &**inside {
            RequestKindOwned::Extended { op } => match &**op {
                ExtendedKindOwned::InLoad { kind, .. } => kind,
                _ => inside,
            },
            _ => inside,
        };
    }
    kind
}

/// What a request `kind` does: [innermost], a time around it opened.
fn action(kind: &RequestKindOwned) -> &RequestKindOwned {
    match kind {
        RequestKindOwned::At { kind, .. } => innermost(kind),
        kind => innermost(kind),
    }
}

/// How many ids of `path`, a path in `api`, lead to the level of the first mount slot whose mounted API it goes into;
/// `None` for a path that stays in `api`, or that `api` doesn't have.
fn slot_on_way(api: &ApiBundleOwned, path: &[ResourceIndex]) -> Option<usize> {
    let at = first_slot(api, path)?;
    let is_inside = path.get(at)?.get().0 == ww_self::mount::API;
    is_inside.then_some(at)
}

/// `path`, a path in `api`, up to the first mount slot on it; all of it where there is none.
pub(crate) fn to_slot<'p>(api: &ApiBundleOwned, path: &'p [ResourceIndex]) -> &'p [ResourceIndex] {
    let slot = first_slot(api, path).and_then(|at| path.get(..at));
    slot.unwrap_or(path)
}

/// How many ids of `path`, a path in `api`, lead to the level of the first mount slot on it.
fn first_slot(api: &ApiBundleOwned, path: &[ResourceIndex]) -> Option<usize> {
    let mut level = &api.root;
    let mut at = 0;
    loop {
        let id = path.get(at)?.get().0;
        let item = level.items.iter().find(|item| item.id.0 == id)?;
        // an array's id, then the element's index
        at += if item.is_array() { 2 } else { 1 };
        if matches!(item.kind, ApiItemKindOwned::Mount { .. }) {
            return Some(at);
        }
        level = item.get_as_level(api).ok()?;
    }
}

/// The release whose ww hub passes requests with a tag on to the slots.
const HUB_TAKES_TAGS: semver::Version = semver::Version::new(0, 29, 0);

/// The version of the ww hub a connection goes through, shared by its [Commander](crate::Commander) and what connects
/// it again.
#[derive(Clone, Default)]
pub(crate) struct ThroughHub(Arc<Mutex<Option<Hub>>>);

struct Hub {
    version: String,
    /// Whether the link still goes through the hub: a live move takes it off.
    route: Option<watch::Receiver<bool>>,
}

impl ThroughHub {
    /// A link is about to start, through the hub of `version` or directly.
    pub(crate) fn set(&self, version: Option<String>, route: Option<watch::Receiver<bool>>) {
        *self.0.locked() = version.map(|version| Hub { version, route });
    }

    /// An error where the hub is too old for requests with a tag: it would refuse them all.
    pub(crate) fn takes_tags(&self) -> Result<(), Error> {
        let hub = self.0.locked();
        let through = |hub: &&Hub| hub.route.as_ref().is_none_or(|route| *route.borrow());
        let Some(hub) = hub.as_ref().filter(through) else {
            return Ok(());
        };
        let ours = env!("CARGO_PKG_VERSION");
        let (Ok(version), Ok(own)) = (
            semver::Version::parse(&hub.version),
            semver::Version::parse(ours),
        ) else {
            return Ok(());
        };
        // before that release: a hub built from the same sources
        if version >= own.min(HUB_TAKES_TAGS) {
            return Ok(());
        }
        Err(Error::Unsupported {
            what: "a view of a mounted API",
            reason: format!(
                "the ww hub {version} is older than this program (WireWeaver {ours}) and doesn't know which API a \
                 request was built for: stop the hub (`ww hub stop`) and let a newer one start"
            ),
        })
    }
}

/// What a view's facts say of its slot; of the device's own API nothing.
#[derive(Clone, Debug, Default)]
pub(crate) struct MountFacts {
    pub(crate) tags: MountTags,
    /// The slot's load counter, `None` for one that doesn't count.
    pub(crate) load: Option<LoadCount>,
    /// The slot refused a request built for this API, and the view hasn't learned since.
    pub(crate) changed: bool,
}

impl MountFacts {
    /// Of the API `presence` names, in a slot of the API with the tags `outer`.
    pub(crate) fn of(outer: &MountTags, presence: &MountPresenceOwned) -> Self {
        MountFacts {
            tags: outer.inside(presence),
            load: match presence {
                MountPresenceOwned::Up { load, .. } => *load,
                _ => None,
            },
            changed: false,
        }
    }

    /// Whether both tell of the same load of the same API, both not refused.
    pub(crate) fn is_same(&self, other: &MountFacts) -> bool {
        self.tags.is_same(&other.tags) && self.load == other.load && self.changed == other.changed
    }
}

/// A value written to a `#[staged]` property and not committed yet.
#[derive(Debug)]
struct Staged {
    path: Vec<ResourceIndex>,
    name: String,
    /// The loads it was written to, see [ViewState::loads]
    loads: Loads,
    /// Which write of the view it was, see [StagedValues::writes]
    write: u64,
}

/// Values past [STAGED_MAX], not known by path: a commit of any level may miss some of them.
#[derive(Debug)]
struct Others {
    loads: Loads,
    /// The last write among them
    write: u64,
}

/// Their name in [Error::StagedLost].
const OTHERS: &str = "others";

/// Which modules a value was written to: another load of any slot on the way is another module, and so may be the
/// same load behind another link, as a device that starts again counts from the beginning.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Loads {
    /// The loads of the slots on the way to the API, the innermost first
    counts: Vec<Option<LoadCount>>,
    /// See [HoldRegistry::links_ended]
    links_ended: u64,
}

/// A staged value in a request that is on its way.
#[derive(Debug)]
pub(crate) struct Write {
    path: Vec<ResourceIndex>,
    name: String,
    loads: Loads,
    /// Which write of the view it is, see [StagedValues::writes]
    write: u64,
    /// Its place among the items of a multi write
    item: usize,
}

/// The paths a write or a multi write goes to; none for any other request.
fn write_targets(path: &[ResourceIndex], kind: &RequestKindOwned) -> Vec<Vec<ResourceIndex>> {
    match action(kind) {
        RequestKindOwned::Write { .. } => vec![path.to_vec()],
        RequestKindOwned::MultiWrite {
            multi_idx,
            in_each_array_id,
            ..
        } => {
            let element = |index| {
                let ids = [Some(ResourceIndex::new(UNib32(index))), *in_each_array_id];
                path.iter().copied().chain(ids.into_iter().flatten())
            };
            // one more than has a place, so that the rest is known to be there
            let indices = multi_idx.iter_u32().take(STAGED_MAX + 1);
            indices.map(|index| element(index).collect()).collect()
        }
        _ => vec![],
    }
}

/// Whether item `item` of a multi request succeeded: its answer starts with a bit for each, the first one highest, 0
/// for an error.
fn is_item_ok(answer: &[u8], item: usize) -> bool {
    let bits = answer.get(item / 8).copied().unwrap_or_default();
    bits & (0x80 >> (item % 8)) != 0
}

/// What a view knows to be staged in the module.
#[derive(Debug, Default)]
struct StagedValues {
    values: Vec<Staged>,
    /// Two at most, the older first: of the loads now, and of any before
    others: Vec<Others>,
    /// Staged values written so far
    writes: u64,
    /// The last commit that applied its values, or named them as lost
    settled: Option<Commit>,
}

impl StagedValues {
    /// Whether the value is known by path now, not one past [STAGED_MAX].
    fn add(&mut self, write: &Write) -> bool {
        let is_known = self.values.len() < STAGED_MAX;
        match is_known {
            true => self.values.push(Staged {
                path: write.path.clone(),
                name: write.name.clone(),
                loads: write.loads.clone(),
                write: write.write,
            }),
            false => self.add_other(write.loads.clone(), write.write),
        }
        is_known
    }

    fn is_empty(&self) -> bool {
        self.values.is_empty() && self.others.is_empty()
    }

    /// A value past [STAGED_MAX] was written in `loads`.
    fn add_other(&mut self, loads: Loads, write: u64) {
        if let Some(others) = self.others.iter_mut().find(|o| o.loads == loads) {
            others.write = write;
            return;
        }
        // both are of loads before: lost all the same, and the later one tells of it
        if self.others.len() == 2 {
            self.others.remove(0);
        }
        self.others.push(Others { loads, write });
    }
}

/// A commit on its way: once it succeeded, what was written before it isn't staged anymore, and once a slot refused it,
/// that is lost.
#[derive(Clone, Debug)]
pub(crate) struct Commit {
    path: Vec<ResourceIndex>,
    /// [StagedValues::writes] when it was sent
    writes: u64,
}

impl Commit {
    /// Whether it applies the value `staged`.
    fn has(&self, staged: &Staged) -> bool {
        self.covers(&staged.path, staged.write)
    }

    /// Whether write number `write` to `path` came before it, at or under its path.
    fn covers(&self, path: &[ResourceIndex], write: u64) -> bool {
        write <= self.writes && path.starts_with(&self.path)
    }
}

/// What a view, its clones and every handle made of them share about the slot.
pub(crate) struct ViewState {
    /// Path of the slot's `api`.
    api: Arc<[ResourceIndex]>,
    /// The view's own facts, which learning replaces: a [fixed](crate::Commander::fixed) clone has others.
    facts: FactsCell,
    /// The API the slot is in, as its path was found. Its tags go on an `Introspect` of the slot.
    outer: MountBinding,
    /// Names the staged values of a view of a generated client whose device tells no API.
    client: OnceLock<IntrospectBundle>,
    staged: Mutex<StagedValues>,
    /// What the program shares with its event loops: counts its links
    program: HoldRegistry,
    /// The slot refused a request: the view's follower learns the API again.
    relearn: Notify,
    /// The status of the view while something keeps it
    status: OnceLock<Weak<watch::Receiver<MountPresenceOwned>>>,
}

impl std::fmt::Debug for ViewState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewState")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}

impl ViewState {
    pub(crate) fn new(
        api: Arc<[ResourceIndex]>,
        facts: FactsCell,
        outer: MountBinding,
        program: HoldRegistry,
    ) -> Arc<Self> {
        Arc::new(ViewState {
            api,
            facts,
            outer,
            client: OnceLock::new(),
            staged: Mutex::default(),
            program,
            relearn: Notify::new(),
            status: OnceLock::new(),
        })
    }

    /// The view follows its slot from now on.
    pub(crate) fn set_status(&self, status: &Status) {
        // a view starts to follow once
        _ = self.status.set(Arc::downgrade(status));
    }

    /// Keeps the view following its slot, `None` when it doesn't anymore.
    pub(crate) fn status(&self) -> Option<Status> {
        self.status.get()?.upgrade()
    }

    /// The view's own facts, see [Self::facts].
    pub(crate) fn facts(&self) -> &FactsCell {
        &self.facts
    }

    fn live(&self) -> Arc<DeviceFacts> {
        self.facts.read_locked().clone()
    }

    /// The API the slot is in: requests to the slot's own items, and an `Introspect` of its `api`, carry its tags.
    pub(crate) fn outer(&self) -> &MountBinding {
        &self.outer
    }

    /// The API a generated client was made for, see [Self::client].
    pub(crate) fn set_client(&self, client: IntrospectBundle) {
        // a view gets one client, before it learns
        _ = self.client.set(client);
    }

    /// Waits until the slot refused a request of the view.
    pub(crate) async fn refused(&self) {
        self.relearn.notified().await;
    }

    /// Path of the slot's level.
    fn slot(&self) -> Vec<u32> {
        let slot = self.api.split_last().map_or(&[][..], |(_, slot)| slot);
        slot.iter().map(|id| id.get().0).collect()
    }

    /// The error of a request with `tags`, which the slot didn't take or wouldn't.
    fn changed(&self, tags: &MountTags) -> Error {
        let live = self.live();
        let is_learned = !live.mount.changed && !live.mount.tags.is_same(tags);
        Error::MountChanged {
            slot: self.slot(),
            now: is_learned.then(|| Box::new(live.connected_device.user_api_version.clone())),
        }
    }

    /// The slot refused a request with `tags`: unless the view learned another API since, its requests are refused here
    /// from now on, and its follower learns.
    fn on_refused(&self, tags: &MountTags) -> Error {
        let mut facts = self.facts.write_locked();
        let is_news = facts.mount.tags.is_same(tags) && !facts.mount.changed;
        if is_news {
            let mut changed = DeviceFacts::clone(&facts);
            changed.mount.changed = true;
            *facts = Arc::new(changed);
        }
        drop(facts);
        if is_news {
            self.relearn.notify_one();
        }
        self.changed(tags)
    }

    /// Requests go to the slot again: the view learned what is there, or couldn't. In that case the slot refuses the
    /// next one again, and the view learns anew.
    pub(crate) fn not_refused(&self) {
        let mut facts = self.facts.write_locked();
        if facts.mount.changed {
            let mut open = DeviceFacts::clone(&facts);
            open.mount.changed = false;
            *facts = Arc::new(open);
        }
    }

    /// Whether the slot counts another load of the API with the same tags: values staged before are lost from now on.
    pub(crate) fn note_load(&self, mount: &MountFacts) -> bool {
        let mut facts = self.facts.write_locked();
        let is_reloaded = facts.mount.tags.is_same(&mount.tags) && facts.mount.load != mount.load;
        if is_reloaded {
            let mut reloaded = DeviceFacts::clone(&facts);
            reloaded.mount.load = mount.load;
            *facts = Arc::new(reloaded);
        }
        is_reloaded
    }

    /// The name of the `#[staged]` property at `path`, `None` for anything else.
    fn staged_name(&self, facts: &DeviceFacts, path: &[ResourceIndex]) -> Option<String> {
        let path = path.strip_prefix(&*self.api)?;
        let path: Vec<u32> = path.iter().map(|id| id.get().0).collect();
        let bundle = facts.device_introspect.as_ref().or(self.client.get())?;
        let chain = bundle.api_bundle.item_chain(&path)?;
        chain.last()?.0.is_staged().then(|| {
            let names = chain.iter().map(|(item, index)| match index {
                Some(index) => format!("{}[{index}]", item.ident),
                None => item.ident.clone(),
            });
            names.collect::<Vec<_>>().join(".")
        })
    }

    /// The loads now: that of this view's slot, then those of the slots around it, as their views know them.
    fn loads(&self) -> Loads {
        let mut counts = vec![self.live().mount.load];
        let mut outer = self.outer.clone();
        while let Some(bound) = outer.bound().cloned() {
            counts.push(bound.view.live().mount.load);
            outer = bound.view.outer.clone();
        }
        Loads {
            counts,
            links_ended: self.program.links_ended(),
        }
    }

    /// Notes the staged values among `targets`, which a request about to be sent writes. What it returns takes its
    /// answer: until then a value written before counts as staged where it was, as the device may refuse the new one.
    fn note_writes(&self, targets: Vec<Vec<ResourceIndex>>) -> Vec<Write> {
        let facts = self.live();
        if facts.mount.load.is_none() {
            return vec![];
        }
        let loads = self.loads();
        let targets = targets.into_iter().enumerate();
        targets
            .filter_map(|(item, path)| {
                let name = self.staged_name(&facts, &path)?;
                self.note(path, name, loads.clone(), item)
            })
            .collect()
    }

    /// `None` for a value past [STAGED_MAX]: it isn't known by path, so its answer changes nothing.
    fn note(
        &self,
        path: Vec<ResourceIndex>,
        name: String,
        loads: Loads,
        item: usize,
    ) -> Option<Write> {
        let mut staged = self.staged.locked();
        staged.writes += 1;
        let write = Write {
            path,
            name,
            loads,
            write: staged.writes,
            item,
        };
        let is_known = staged.values.iter().any(|s| s.path == write.path);
        (is_known || staged.add(&write)).then_some(write)
    }

    /// The device took `write`: written again after a reload, the value isn't lost anymore.
    fn written(&self, write: &Write) {
        let mut staged = self.staged.locked();
        match staged.values.iter_mut().find(|s| s.path == write.path) {
            Some(known) if known.write <= write.write => {
                known.loads = write.loads.clone();
                known.write = write.write;
            }
            Some(_) => {}
            // a commit sent after it was answered first, or a commit named the value as lost meanwhile
            None => {
                let is_settled = staged.settled.as_ref();
                if !is_settled.is_some_and(|commit| commit.covers(&write.path, write.write)) {
                    staged.add(write);
                }
            }
        }
    }

    /// The device refused `write`: what was staged before it is as it was.
    fn write_refused(&self, write: &Write) {
        let mut staged = self.staged.locked();
        let is_it = |s: &Staged| s.write == write.write && s.path == write.path;
        staged.values.retain(|s| !is_it(s));
    }

    /// `answer` to the request with `writes`.
    fn writes_answered(&self, writes: &[Write], answer: &Result<Vec<u8>, Error>, is_multi: bool) {
        for write in writes {
            let is_taken = match answer {
                Ok(data) if is_multi => is_item_ok(data, write.item),
                Ok(_) => true,
                Err(Error::RemoteError(_) | Error::Common(_)) => false,
                // nobody knows: a value written before counts as it was, a new one as staged
                Err(_) => continue,
            };
            match is_taken {
                true => self.written(write),
                false => self.write_refused(write),
            }
        }
    }

    /// Refuses a commit at `path` where values went with a load before, and forgets those. The others stay until a
    /// commit succeeded, see [Self::committed].
    fn on_commit(&self, path: &[ResourceIndex], loads: &Loads) -> Result<(), Error> {
        let mut staged = self.staged.locked();
        let is_lost = |s: &Staged| s.loads != *loads && s.path.starts_with(path);
        let are_lost = |o: &Others| o.loads != *loads;
        self.take_lost(&mut staged, is_lost, are_lost)
            .map_or(Ok(()), Err)
    }

    /// Refuses `commit` as it goes out where values went with a link that ended while it waited.
    fn on_sending(&self, commit: &Commit) -> Result<(), Error> {
        let mut staged = self.staged.locked();
        let links_ended = self.program.links_ended();
        let is_lost = |s: &Staged| s.loads.links_ended != links_ended && commit.has(s);
        let are_lost = |o: &Others| o.loads.links_ended != links_ended && o.write <= commit.writes;
        self.take_lost(&mut staged, is_lost, are_lost)
            .map_or(Ok(()), Err)
    }

    /// A slot refused `commit`: the module that held what was written before it is gone. The error that names those
    /// values, which are forgotten; `None` when the view knew of none.
    fn commit_refused(&self, commit: &Commit) -> Option<Error> {
        let mut staged = self.staged.locked();
        staged.settled = Some(commit.clone());
        let are_lost = |o: &Others| o.write <= commit.writes;
        self.take_lost(&mut staged, |s| commit.has(s), are_lost)
    }

    /// Forgets the values that are lost: the error that names them, `None` without any.
    fn take_lost(
        &self,
        staged: &mut StagedValues,
        is_lost: impl Fn(&Staged) -> bool,
        are_lost: impl Fn(&Others) -> bool,
    ) -> Option<Error> {
        let lost = staged.values.extract_if(.., |s| is_lost(s));
        let mut values: Vec<String> = lost.map(|s| s.name).collect();
        let others = staged.others.len();
        staged.others.retain(|o| !are_lost(o));
        if staged.others.len() < others {
            values.push(OTHERS.into());
        }
        (!values.is_empty()).then(|| Error::StagedLost {
            slot: self.slot(),
            values,
        })
    }

    /// The device took `commit`: what was written before it is applied. After one that failed the values stay known, so
    /// that the next commit still tells when a reload took them.
    fn committed(&self, commit: &Commit) {
        let mut staged = self.staged.locked();
        staged.settled = Some(commit.clone());
        staged.values.retain(|s| !commit.has(s));
        // which level each of them is in isn't known: only a commit of the whole API has them all
        if self.api.starts_with(&commit.path) {
            staged.others.retain(|o| o.write > commit.writes);
        }
    }
}

/// What the requests of a handle and its clones are built for: the tags they carry, and the view to tell when the slot
/// refuses one.
#[derive(Clone, Default)]
pub struct MountBinding(BuiltFor);

#[derive(Clone, Default)]
enum BuiltFor {
    /// No tags, and nothing known of the API.
    #[default]
    Unknown,
    /// The device's own API: no tags. Its facts name a slot that a request goes into without a view of it.
    Device(Arc<ToDevice>),
    View(Arc<Bound>),
}

impl std::fmt::Debug for MountBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut tuple = f.debug_tuple("MountBinding");
        match &self.0 {
            BuiltFor::Unknown => tuple.finish(),
            BuiltFor::Device(_) => tuple.field(&"device").finish(),
            BuiltFor::View(bound) => tuple.field(bound).finish(),
        }
    }
}

struct ToDevice {
    /// What is known of the device, replaced as it is learned again
    facts: FactsCell,
    /// The facts its requests are built from
    built_for: Arc<DeviceFacts>,
    gate: Arc<ApiGate>,
}

#[derive(Debug)]
struct Bound {
    view: Arc<ViewState>,
    /// A resume moves the handle and its clones to the API learned since.
    tags: RwLock<MountTags>,
}

impl MountBinding {
    pub(crate) fn new(view: Arc<ViewState>, tags: MountTags) -> Self {
        MountBinding(BuiltFor::View(Arc::new(Bound {
            view,
            tags: RwLock::new(tags),
        })))
    }

    /// For requests to the device's own API, built from `built_for`, what `facts` had.
    pub(crate) fn of_device(
        facts: FactsCell,
        built_for: Arc<DeviceFacts>,
        gate: Arc<ApiGate>,
    ) -> Self {
        MountBinding(BuiltFor::Device(Arc::new(ToDevice {
            facts,
            built_for,
            gate,
        })))
    }

    /// The device's own API as these requests name it: the slot of a view is in it, or in the API of another view.
    fn device(&self) -> Option<&ToDevice> {
        match &self.0 {
            BuiltFor::Unknown => None,
            BuiltFor::Device(device) => Some(device),
            BuiltFor::View(bound) => bound.view.outer.device(),
        }
    }

    /// Queues `command`, a request of this handle or what goes with one, see [ApiGate::send].
    pub(crate) fn send(
        &self,
        permit: mpsc::Permit<'_, Command>,
        command: Command,
    ) -> Result<(), Error> {
        match self.device() {
            Some(device) => device.gate.send(&device.built_for, permit, command),
            None => {
                permit.send(command);
                Ok(())
            }
        }
    }

    fn bound(&self) -> Option<&Arc<Bound>> {
        match &self.0 {
            BuiltFor::View(bound) => Some(bound),
            BuiltFor::Unknown | BuiltFor::Device(_) => None,
        }
    }

    pub(crate) fn tags(&self) -> MountTags {
        match self.bound() {
            Some(bound) => bound.tags.read_locked().clone(),
            None => MountTags::default(),
        }
    }

    /// This binding's view with the `tags` of what it shares with other views (an observed level): a refusal is told to
    /// the view that asks.
    pub(crate) fn with_tags(&self, tags: MountTags) -> MountBinding {
        match self.bound() {
            Some(bound) => MountBinding::new(bound.view.clone(), tags),
            None => self.clone(),
        }
    }

    /// Whether requests of both carry the same tags.
    pub(crate) fn is_same(&self, other: &MountBinding) -> bool {
        self.tags().is_same(&other.tags())
    }

    /// Whether both are of one view.
    pub(crate) fn is_of_view(&self, other: &MountBinding) -> bool {
        matches!((self.bound(), other.bound()), (Some(a), Some(b)) if Arc::ptr_eq(&a.view, &b.view))
    }

    /// The handle's resource holds in the API `now` is for: its requests are for that one from now on.
    pub(crate) fn move_to(&self, now: &MountBinding) {
        if let Some(bound) = self.bound() {
            let tags = now.tags();
            *bound.tags.write_locked() = tags;
        }
    }

    /// Refuses what the slot would: a request built for another API than the view knows now, and any after the slot
    /// refused one, until the view learned.
    pub(crate) fn check(&self) -> Result<(), Error> {
        let Some(bound) = self.bound() else {
            return Ok(());
        };
        bound.view.outer.check()?;
        let tags = self.tags();
        let live = bound.view.live();
        if live.mount.changed || !live.mount.tags.is_same(&tags) {
            return Err(bound.view.changed(&tags));
        }
        Ok(())
    }

    /// The error for a request of this handle that is refused before it is built.
    pub(crate) fn changed(&self) -> Error {
        match self.bound() {
            Some(bound) => bound.view.changed(&self.tags()),
            None => Error::MountChanged {
                slot: vec![],
                now: None,
            },
        }
    }

    /// `kind` as it goes on the wire to `path_kind`, with the tags around it. A commit names the loads its values were
    /// staged in too: the view may hear of a reload only after the commit left.
    pub(crate) fn build(
        &self,
        path_kind: &PathKindOwned,
        kind: RequestKindOwned,
    ) -> Result<RequestKindOwned, Error> {
        self.check()?;
        let Some(bound) = self.bound() else {
            return Ok(kind);
        };
        let path = match path_kind {
            PathKindOwned::Absolute { path } => Some(path),
            _ => None,
        };
        if matches!(action(&kind), RequestKindOwned::Commit) {
            let loads = bound.view.loads();
            if let Some(path) = path {
                // what is left was staged in `loads`
                bound.view.on_commit(path, &loads)?;
            }
            return Ok(self.tags().wrap_commit(kind, &loads.counts));
        }
        Ok(self.wrap(kind))
    }

    /// `kind` with the tags around it, whatever the view knows by now: for what the event loop writes (an
    /// acknowledgement, a close), which the slot refuses once it is late.
    pub(crate) fn wrap(&self, kind: RequestKindOwned) -> RequestKindOwned {
        match self.bound() {
            Some(bound) => bound.tags.read_locked().wrap(kind),
            None => kind,
        }
    }

    /// The API the slot is in, for an `Introspect` of the slot's `api`: it goes without the slot's own tag, as it is
    /// how a client learns an API it doesn't know.
    pub(crate) fn outer(&self) -> MountBinding {
        match self.bound() {
            Some(bound) => bound.view.outer().clone(),
            None => MountBinding::default(),
        }
    }

    /// `done_tx` for `request`, built with these tags: a refusal by the slot becomes [Error::MountChanged], or
    /// [Error::StagedLost] for a commit of staged values, and the view learns again. One by a slot further in, whose
    /// API the request doesn't name, becomes [Error::NeedsMountView]. Which slot refused isn't in the answer, so the
    /// path tells: without the introspection data of the API it is taken as the view's own.
    pub(crate) fn watch(
        &self,
        done_tx: impl Into<ResponseSender>,
        request: &[u8],
    ) -> ResponseSender {
        let done_tx = done_tx.into();
        let view = self.bound().map(|bound| (bound.view.clone(), self.tags()));
        let inner = self.inner_slot(request);
        if view.is_none() && inner.is_none() {
            return done_tx;
        }
        let commit = self.commit_in(request);
        let (writes, is_multi) = self.writes_in(request).unwrap_or_default();
        done_tx.watched_by(Refusal {
            view,
            inner,
            commit,
            writes,
            is_multi,
        })
    }

    /// The staged values `request` writes, noted as it is sent, and whether it is a multi write.
    fn writes_in(&self, request: &[u8]) -> Option<(Vec<Write>, bool)> {
        let view = &self.bound()?.view;
        view.live().mount.load?;
        let read = Request::from_ww_bytes(request).ok()?;
        let kind = match &read.kind {
            RequestKind::At { kind, .. } => kind.read().ok()?,
            kind => kind.clone(),
        };
        let PathKind::Absolute { path } = &read.path_kind else {
            return None;
        };
        let (targets, is_multi) = match kind.innermost().ok()? {
            RequestKind::Write { .. } => (
                vec![path.iter().collect::<Result<Vec<_>, _>>().ok()?],
                false,
            ),
            RequestKind::MultiWrite { .. } => {
                let request = RequestOwned::from_ww_bytes_owned(request).ok()?;
                (Self::targets(&request.path_kind, &request.kind), true)
            }
            _ => return None,
        };
        Some((view.note_writes(targets), is_multi))
    }

    /// The paths that a request of `kind` to `path_kind` writes to.
    pub(crate) fn targets(
        path_kind: &PathKindOwned,
        kind: &RequestKindOwned,
    ) -> Vec<Vec<ResourceIndex>> {
        match path_kind {
            PathKindOwned::Absolute { path } => write_targets(path, kind),
            _ => vec![],
        }
    }

    /// A request that writes to `targets` was sent and nothing answers it: it counts as done.
    pub(crate) fn wrote(&self, targets: Vec<Vec<ResourceIndex>>) {
        let Some(bound) = self.bound() else {
            return;
        };
        for write in bound.view.note_writes(targets) {
            bound.view.written(&write);
        }
    }

    /// The commit that `kind` to `path_kind` is, `None` for any other request and where the view knows of nothing
    /// staged. [Self::committed] takes it.
    pub(crate) fn commit_of(
        &self,
        path_kind: &PathKindOwned,
        kind: &RequestKindOwned,
    ) -> Option<Commit> {
        let bound = self.bound()?;
        let PathKindOwned::Absolute { path } = path_kind else {
            return None;
        };
        if !matches!(action(kind), RequestKindOwned::Commit) {
            return None;
        }
        let staged = bound.view.staged.locked();
        (!staged.is_empty()).then(|| Commit {
            path: path.clone(),
            writes: staged.writes,
        })
    }

    /// `commit` was sent and nothing answers it: it counts as done.
    pub(crate) fn committed(&self, commit: Option<Commit>) {
        if let (Some(bound), Some(commit)) = (self.bound(), commit) {
            bound.view.committed(&commit);
        }
    }

    /// [Self::commit_of] a request as it is sent.
    fn commit_in(&self, request: &[u8]) -> Option<Commit> {
        // few views have staged values: the others don't read each request again
        if self.bound()?.view.staged.locked().is_empty() {
            return None;
        }
        let request = RequestOwned::from_ww_bytes_owned(request).ok()?;
        self.commit_of(&request.path_kind, &request.kind)
    }

    /// Path of the slot that `request` goes into past the API these tags are for, as the device names it.
    fn inner_slot(&self, request: &[u8]) -> Option<Vec<u32>> {
        let (facts, root, client) = match &self.0 {
            BuiltFor::Unknown => return None,
            BuiltFor::Device(device) => (device.facts.read_locked().clone(), &[][..], None),
            BuiltFor::View(bound) => {
                let view = &bound.view;
                (view.live(), &*view.api, view.client.get())
            }
        };
        let api = facts.device_introspect.as_ref().or(client)?;
        let request = Request::from_ww_bytes(request).ok()?;
        let PathKind::Absolute { path } = &request.path_kind else {
            return None;
        };
        let path: Vec<ResourceIndex> = path.iter().collect::<Result<_, _>>().ok()?;
        let below = path.strip_prefix(root)?;
        let len = root.len() + slot_on_way(&api.api_bundle, below)?;
        Some(path[..len].iter().map(|id| id.get().0).collect())
    }
}

/// What the answer of a request says of its API: what a refusal means, and what became of a commit.
#[derive(Debug)]
pub(crate) struct Refusal {
    /// The view the request belongs to and the tags it went out with
    view: Option<(Arc<ViewState>, MountTags)>,
    /// The slot it goes into without its tag. That one refuses it whatever is mounted there, if it counts its loads:
    /// the API doesn't say whether it does, so the request is sent
    inner: Option<Vec<u32>>,
    /// The request is a commit of the view
    commit: Option<Commit>,
    /// The staged values it writes
    writes: Vec<Write>,
    /// It is a multi write, whose answer tells of each item
    is_multi: bool,
}

impl Refusal {
    /// Whether the request may still go out. A commit that waited while the link went doesn't: the device may have
    /// started again without the values, and would answer that it applied them.
    pub(crate) fn may_go(&self) -> Result<(), Error> {
        let (Some((view, _)), Some(commit)) = (&self.view, &self.commit) else {
            return Ok(());
        };
        view.on_sending(commit)
    }

    /// `answer` as the program gets it. The request is never sent again: it was built for an API that is gone, or
    /// for none.
    pub(crate) fn read(self, answer: Result<Vec<u8>, Error>) -> Result<Vec<u8>, Error> {
        if let Some((view, _)) = &self.view {
            view.writes_answered(&self.writes, &answer, self.is_multi);
        }
        match (answer, self.inner, self.view) {
            (Err(Error::RemoteError(e)), inner, view)
                if matches!(e.kind, ErrorKindOwned::MountChanged) =>
            {
                Err(match (inner, view) {
                    (Some(slot), _) => Error::NeedsMountView { slot },
                    (None, Some((view, tags))) => {
                        let changed = view.on_refused(&tags);
                        let lost = self.commit.and_then(|commit| view.commit_refused(&commit));
                        lost.unwrap_or(changed)
                    }
                    (None, None) => Error::RemoteError(e),
                })
            }
            (Ok(answer), _, Some((view, _))) => {
                if let Some(commit) = &self.commit {
                    view.committed(commit);
                }
                Ok(answer)
            }
            (answer, ..) => answer,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use wire_weaver::shrink_wrap::SerializeShrinkWrapOwned;
    use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
    use ww_si::origins::UnixMicros;
    use ww_version::{ApiHashOwned, ApiHashPairOwned, FullVersionOwned, VersionOwned};

    fn hash(byte: u8) -> ApiHashPairOwned {
        let hash = ApiHashOwned {
            hash: vec![byte; 16],
        };
        ApiHashPairOwned {
            no_docs: hash.clone(),
            with_docs: hash,
        }
    }

    pub(crate) fn up(byte: u8, load: Option<u8>) -> MountPresenceOwned {
        MountPresenceOwned::Up {
            api: FullVersionOwned::new("mounted".into(), VersionOwned::new(0, 1, 0)),
            hash: hash(byte),
            wire: None,
            load: load.map(LoadCount),
        }
    }

    fn call() -> RequestKindOwned {
        RequestKindOwned::Call {
            args: TailBytesOwned(vec![1]),
        }
    }

    /// The tags around `kind`, the outermost first.
    fn tags_of(mut kind: &RequestKindOwned) -> Vec<ApiTag> {
        let mut tags = vec![];
        while let RequestKindOwned::Extended { op } = kind
            && let ExtendedKindOwned::InMount { api, kind: inside } = &**op
        {
            tags.push(*api);
            kind = inside;
        }
        tags
    }

    pub(crate) fn tag(byte: u8) -> ApiTag {
        ApiTag::of_owned(&hash(byte)).unwrap()
    }

    #[test]
    fn the_outermost_slots_tag_is_outside() {
        let tags = MountTags::default()
            .inside(&up(1, Some(0)))
            .inside(&up(2, Some(0)));
        let wrapped = tags.wrap(call());
        assert_eq!(tags_of(&wrapped), [tag(1), tag(2)]);
        assert!(matches!(innermost(&wrapped), RequestKindOwned::Call { .. }));
        assert!(tags.is_tagged());
    }

    /// Every slot is told its own load, right inside of its tag. One that carries no tag is told none.
    #[test]
    fn a_commit_names_the_load_of_each_tagged_slot() {
        let commit = || RequestKindOwned::Commit;
        let one = MountTags::default().inside(&up(1, Some(3)));
        let two = one.inside(&up(2, Some(4)));
        let loads = [Some(LoadCount(4)), Some(LoadCount(3))];
        let inner = commit().in_load(LoadCount(4)).in_mount(tag(2));
        let expected = inner.in_load(LoadCount(3)).in_mount(tag(1));
        let wrapped = two.wrap_commit(commit(), &loads);
        assert_eq!(bytes(&wrapped), bytes(&expected));
        assert!(matches!(innermost(&wrapped), RequestKindOwned::Commit));

        // the inner slot counts no loads
        let untagged = one.inside(&up(2, None));
        let wrapped = untagged.wrap_commit(commit(), &[None, Some(LoadCount(3))]);
        let expected = commit().in_load(LoadCount(3)).in_mount(tag(1));
        assert_eq!(bytes(&wrapped), bytes(&expected));

        let old = MountTags::default().inside(&up(1, None));
        let plain = old.wrap_commit(commit(), &[None]);
        assert!(matches!(plain, RequestKindOwned::Commit));
    }

    /// The time of a timed commit stays outside: the slot compares when it comes.
    #[test]
    fn a_timed_commit_names_its_load_inside_the_time() {
        let at = RequestKindOwned::At {
            t: UnixMicros::from_raw(7),
            kind: Box::new(RequestKindOwned::Commit),
        };
        let tags = MountTags::default().inside(&up(1, Some(3)));
        let wrapped = tags.wrap_commit(at, &[Some(LoadCount(3))]);
        let RequestKindOwned::At { kind, .. } = &wrapped else {
            panic!("the time is inside: {wrapped:?}");
        };
        let expected = RequestKindOwned::Commit.in_load(LoadCount(3));
        assert_eq!(bytes(kind), bytes(&expected.in_mount(tag(1))));
        assert!(matches!(action(&wrapped), RequestKindOwned::Commit));
    }

    fn bytes(kind: &RequestKindOwned) -> Vec<u8> {
        kind.to_ww_bytes_owned().unwrap()
    }

    /// A view of the API at 0.1, which learned nothing.
    fn view_state() -> Arc<ViewState> {
        let api = ww_client_server::resource_path([0, 1]);
        let facts = crate::Commander::new(tokio::sync::mpsc::channel(1).0).facts();
        let facts = Arc::new(RwLock::new(facts));
        ViewState::new(
            Arc::new(api),
            facts,
            MountBinding::default(),
            HoldRegistry::default(),
        )
    }

    /// Written to load `count` on the first link.
    fn loads(count: u8) -> Loads {
        Loads {
            counts: vec![Some(LoadCount(count))],
            links_ended: 0,
        }
    }

    fn lost(error: Error) -> Vec<String> {
        match error {
            Error::StagedLost { values, .. } => values,
            other => panic!("nothing is lost: {other:?}"),
        }
    }

    /// The values past the ones known by name may be anywhere: a commit of one level names them too once they are gone,
    /// and only a commit of the whole API ends them.
    #[test]
    fn a_commit_of_a_level_names_the_values_past_the_known_ones() {
        let view = view_state();
        let at = |ids: &[u32]| -> Vec<ResourceIndex> {
            let ids = ids.iter().map(|id| ResourceIndex::new(UNib32(*id)));
            view.api.iter().copied().chain(ids).collect()
        };
        let write = |path, load| {
            if let Some(write) = view.note(path, "known".into(), loads(load), 0) {
                view.written(&write);
            }
        };
        let count = u32::try_from(STAGED_MAX).unwrap();
        let fill = |load| {
            for i in 0..count {
                write(at(&[1, i]), load);
            }
            write(at(&[2, 0]), load);
        };
        let commit = |path| Commit {
            path,
            writes: view.staged.locked().writes,
        };

        fill(1);
        view.committed(&commit(at(&[2])));
        view.on_commit(&at(&[2]), &loads(1)).unwrap();
        // written after the reload, they don't hide the ones before
        write(at(&[2, 1]), 2);
        let error = view.on_commit(&at(&[2]), &loads(2)).unwrap_err();
        assert_eq!(lost(error), ["others"]);
        view.on_commit(&at(&[2]), &loads(2)).unwrap();
        // the ones of this load are known still
        let error = view.on_commit(&at(&[2]), &loads(3)).unwrap_err();
        assert_eq!(lost(error), ["others"]);

        fill(3);
        view.committed(&commit(at(&[])));
        view.on_commit(&at(&[]), &loads(4)).unwrap();
    }

    /// The answer to a multi write tells of each item: the refused one stays where it was staged before.
    #[test]
    fn an_item_refused_in_a_multi_write_changes_nothing() {
        let view = view_state();
        let at = |id| ww_client_server::resource_path([0, 1, id]).to_vec();
        let note = |id: u32, load| {
            let item = id as usize;
            view.note(at(id), format!("v{id}"), loads(load), item)
                .unwrap()
        };
        let before = [note(0, 1), note(1, 1)];
        view.writes_answered(&before, &Ok(vec![0b1100_0000]), true);
        let again = [note(0, 2), note(1, 2), note(2, 2)];
        view.writes_answered(&again, &Ok(vec![0b1000_0000]), true);
        let api = view.api.to_vec();
        let error = view.on_commit(&api, &loads(2)).unwrap_err();
        assert_eq!(lost(error), ["v1"]);
        let error = view.on_commit(&api, &loads(3)).unwrap_err();
        assert_eq!(lost(error), ["v0"], "v2 was never staged");
    }

    /// A commit built on one link and sent on the next one: the module there may be a new one with the same load.
    #[test]
    fn a_commit_that_waited_for_another_link_is_not_sent() {
        let view = view_state();
        let path = ww_client_server::resource_path([0, 1, 0]).to_vec();
        let written = view.note(path, "level".into(), loads(1), 0).unwrap();
        view.written(&written);
        let refusal = Refusal {
            view: Some((view.clone(), MountTags::default())),
            inner: None,
            commit: Some(Commit {
                path: view.api.to_vec(),
                writes: 1,
            }),
            writes: vec![],
            is_multi: false,
        };
        let (done_tx, _done_rx) = tokio::sync::oneshot::channel();
        let done_tx = ResponseSender::from(done_tx).watched_by(refusal);
        done_tx.may_go().unwrap();
        view.program.link_ended();
        assert_eq!(lost(done_tx.may_go().unwrap_err()), ["level"]);
    }

    #[test]
    fn the_time_stays_around_the_tags() {
        let at = RequestKindOwned::At {
            t: UnixMicros::from_raw(7),
            kind: Box::new(call()),
        };
        let wrapped = MountTags::default().inside(&up(1, Some(0))).wrap(at);
        let RequestKindOwned::At { kind, .. } = &wrapped else {
            panic!("the time is inside: {wrapped:?}");
        };
        assert_eq!(tags_of(kind), [tag(1)]);
        assert!(matches!(action(&wrapped), RequestKindOwned::Call { .. }));
        assert!(matches!(innermost(&wrapped), RequestKindOwned::At { .. }));
    }

    /// Inside a slot that doesn't count its loads nothing more is tagged: it couldn't take the wrapper off. The tags
    /// of the slots before it stay.
    #[test]
    fn a_slot_without_a_count_ends_the_tags() {
        let old = MountTags::default().inside(&up(1, None));
        assert!(!old.is_tagged());
        let inside = old.inside(&up(2, Some(0)));
        assert!(!inside.is_tagged());
        assert!(tags_of(&inside.wrap(call())).is_empty());

        let new = MountTags::default().inside(&up(1, Some(0)));
        let inside = new.inside(&up(2, None)).inside(&up(3, Some(0)));
        assert_eq!(tags_of(&inside.wrap(call())), [tag(1)]);
        assert!(!inside.is_tagged());
    }

    #[test]
    fn no_more_layers_than_a_slot_opens() {
        let mut tags = MountTags::default();
        for _ in 0..=MOUNT_LAYERS_MAX {
            tags = tags.inside(&up(1, Some(0)));
        }
        assert_eq!(tags_of(&tags.wrap(call())).len(), MOUNT_LAYERS_MAX);
    }

    #[test]
    fn a_hub_of_this_version_takes_tags_and_an_old_one_doesnt() {
        let hub = ThroughHub::default();
        hub.takes_tags().unwrap();
        hub.set(Some(env!("CARGO_PKG_VERSION").into()), None);
        hub.takes_tags().unwrap();
        hub.set(Some("0.1.0".into()), None);
        assert!(matches!(hub.takes_tags(), Err(Error::Unsupported { .. })));

        let (route, through) = watch::channel(true);
        hub.set(Some("0.1.0".into()), Some(through));
        assert!(hub.takes_tags().is_err());
        // a live move to the device
        route.send_replace(false);
        hub.takes_tags().unwrap();
    }
}
