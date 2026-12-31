//! Mount slots inside the APIs of backends (SRV-130): which module each has, for the server's hook.
//!
//! A backend's own slots can be filled with anything at any time, so nobody asks for them beforehand. The first request
//! that goes into one waits while the slot's control link asks the backend: it observes the inner slot's presence, reads
//! it, and learns the API there from its introspection data. From then on the [Learner] follows the presence, and later
//! requests are judged at once. [InnerApis] is what the connections and the learners share.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned, UNib32,
    UVlq32Backfill,
};
use wire_weaver::ww_api::mount::{LoadCount, MountPresenceOwned};
use ww_client_server::mount::ApiTag;
use ww_client_server::observe::{ObserveEntry, ObserveGranted, ObserveMode, ObserveRequestOwned};
use ww_client_server::ww_si::Micros;
use ww_client_server::{
    Event, EventKind, PathKindOwned, Priority, RequestKindOwned, RequestOwned, ResourceIndex,
    StreamSideband,
};
use ww_device::Instant;
use ww_device::wakers::is_same_task;
use ww_self::ApiBundleOwned;
use ww_self::mount::PRESENCE;

use super::connect::Connect;
use super::link::BackendLink;
use super::table::{
    INTROSPECT_SEQ, INTROSPECTION_LEN_MAX, Learn, MountRoutes, Part, introspection_part, paths,
};

/// The inner slots of one backend that are followed at a time: the one unused for the longest time goes first.
const INNER_SLOTS_MAX: usize = 64;
/// A backend that didn't tell what an inner slot has within this time doesn't tell it at all.
const LEARN_TIMEOUT: Duration = Duration::from_secs(5);

/// The module in an inner slot.
#[derive(Clone, Debug)]
pub(super) struct Module {
    pub api: Arc<ApiBundleOwned>,
    pub tag: ApiTag,
    pub load: LoadCount,
}

/// What is known of the slots inside the backends' APIs, by the front's path of their `api`.
#[derive(Debug, Default)]
pub(super) struct InnerApis {
    /// Somebody answers what is asked ([Mounts::run](super::Mounts::run)).
    is_learning: bool,
    /// Counts what is asked and used: each gets the next number.
    count: u64,
    slots: BTreeMap<Vec<u32>, InnerSlot>,
    /// Something was asked, or a slot isn't used any more, since the learners looked.
    has_news: bool,
    /// Who drives the learners.
    learner: Option<Waker>,
}

#[derive(Debug)]
struct InnerSlot {
    /// Tells it from an earlier one at the same path.
    id: u64,
    /// `None` until it is learned.
    module: Option<Module>,
    /// The last question asked, and the last one answered.
    asked: u64,
    answered: u64,
    used: u64,
    waiting: Vec<Waker>,
}

/// An inner slot as its learner sees it.
struct Wanted {
    path: Vec<u32>,
    id: u64,
    /// The question to answer, `None` when all are.
    question: Option<u64>,
}

impl InnerApis {
    fn next(&mut self) -> u64 {
        self.count += 1;
        self.count
    }

    /// Whether the slots are learned from now on; without that nobody waits for one.
    pub fn set_learning(&mut self, is_learning: bool) {
        self.is_learning = is_learning;
        self.remove_below(&[]);
    }

    /// The module in the slot at `path`, which a request uses now.
    pub fn used(&mut self, path: &[u32]) -> Option<Module> {
        let used = self.next();
        let slot = self.slots.get_mut(path)?;
        slot.used = used;
        slot.module.clone()
    }

    /// Asks what the slot at `path` has now, inside the API of the backend at `direct`: the number of the question, for
    /// [poll_answered](Self::poll_answered). `None` when nobody would answer.
    pub fn ask(&mut self, direct: &[u32], path: &[u32]) -> Option<u64> {
        if !self.is_learning {
            return None;
        }
        if !self.slots.contains_key(path) && self.below(direct).count() >= INNER_SLOTS_MAX {
            let unused = self
                .below(direct)
                .filter(|(_, slot)| slot.module.is_some() && slot.answered == slot.asked)
                .min_by_key(|(_, slot)| slot.used)
                .map(|(path, _)| path.clone())?;
            self.remove_below(&unused);
        }
        let question = self.next();
        let slot = self
            .slots
            .entry(path.to_vec())
            .or_insert_with(|| InnerSlot {
                id: question,
                module: None,
                asked: question,
                answered: 0,
                used: question,
                waiting: Vec::new(),
            });
        slot.asked = question;
        self.tell_learner();
        Some(question)
    }

    /// Ready once `question` about the slot at `path` was answered, or the slot isn't followed any more.
    pub fn poll_answered(&mut self, path: &[u32], question: u64, cx: &mut Context<'_>) -> Poll<()> {
        match self.slots.get_mut(path) {
            Some(slot) if slot.answered < question => {
                if !(slot.waiting.iter()).any(|waiting| is_same_task(waiting, cx.waker())) {
                    slot.waiting.push(cx.waker().clone());
                }
                Poll::Pending
            }
            _ => Poll::Ready(()),
        }
    }

    /// Ready when the learners have something to do ([wanted](Self::wanted)).
    pub fn poll_news(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if self.has_news {
            return Poll::Ready(());
        }
        self.learner = Some(cx.waker().clone());
        Poll::Pending
    }

    /// The learners look at every slot now.
    pub fn take_news(&mut self) {
        self.has_news = false;
    }

    fn tell_learner(&mut self) {
        self.has_news = true;
        if let Some(waker) = self.learner.take() {
            waker.wake();
        }
    }

    /// Nothing is known any more of the slot at `path` and of those inside its API: who waits goes on without it.
    pub fn remove_below(&mut self, path: &[u32]) {
        let gone: Vec<_> = self.below(path).map(|(path, _)| path.clone()).collect();
        for path in &gone {
            for waker in self.slots.remove(path).into_iter().flat_map(|s| s.waiting) {
                waker.wake();
            }
        }
        if !gone.is_empty() {
            self.tell_learner();
        }
    }

    /// The slot at `path` and those further in.
    fn below<'s>(&'s self, path: &'s [u32]) -> impl Iterator<Item = (&'s Vec<u32>, &'s InnerSlot)> {
        self.slots
            .range(path.to_vec()..)
            .take_while(move |(slot, _)| slot.starts_with(path))
    }

    fn wanted(&self, direct: &[u32]) -> Vec<Wanted> {
        self.below(direct)
            .map(|(path, slot)| Wanted {
                path: path.clone(),
                id: slot.id,
                question: (slot.answered < slot.asked).then_some(slot.asked),
            })
            .collect()
    }

    /// The tags of the inner slots around the one at `path`, the outermost first.
    fn around(&self, path: &[u32]) -> Vec<ApiTag> {
        self.slots
            .iter()
            .filter(|(slot, _)| slot.len() < path.len() && path.starts_with(slot))
            .filter_map(|(_, slot)| Some(slot.module.as_ref()?.tag))
            .collect()
    }

    /// The slot `id` at `path` has `module`, as asked with `question`. For `None` the backend doesn't tell.
    fn answer(&mut self, path: &[u32], id: u64, question: u64, module: Option<Module>) {
        let Some(slot) = self.slots.get_mut(path).filter(|slot| slot.id == id) else {
            return;
        };
        let Some(module) = module else {
            self.remove_below(path);
            return;
        };
        let before = slot.module.replace(module.clone());
        slot.answered = question;
        let waiting = std::mem::take(&mut slot.waiting);
        let is_same = |before: Module| before.tag == module.tag && before.load == module.load;
        if !before.is_some_and(is_same) {
            // what is further in went with the module before
            let id = path.to_vec();
            let inside: Vec<_> = self
                .below(path)
                .map(|(slot, _)| slot.clone())
                .filter(|slot| *slot != id)
                .collect();
            for slot in inside {
                self.remove_below(&slot);
            }
        }
        for waker in waiting {
            waker.wake();
        }
    }
}

/// Asks one backend, on its slot's control link, what the slots inside its API have, and follows them.
pub(super) struct Learner {
    /// The front's path of the `api` of the backend's own slot.
    direct: Vec<u32>,
    /// Of the last request.
    seq: u32,
    slots: BTreeMap<Vec<u32>, Following>,
}

/// An inner slot being learned or followed.
struct Following {
    id: u64,
    /// The APIs of the inner slots around it, the outermost first.
    around: Vec<ApiTag>,
    /// The question the step answers.
    question: u64,
    step: Step,
    /// The presence changed since it was read.
    is_stale: bool,
    /// The step's answers must come before.
    until: Instant,
}

/// What is waited for, by the seq of its request.
enum Step {
    /// The grant to observe the presence.
    Observe(u32),
    /// The presence; the API learned before it, to be told only when the slot still has it.
    Presence(u32, Option<Module>),
    /// The introspection data of the API with the tag and load.
    Introspection {
        seq: u32,
        tag: ApiTag,
        load: LoadCount,
        bytes: Vec<u8>,
        too_big: bool,
    },
    /// Nothing but a change of the presence.
    Follow,
}

impl Step {
    fn seq(&self) -> Option<u32> {
        match self {
            Step::Observe(seq) | Step::Presence(seq, _) | Step::Introspection { seq, .. } => {
                Some(*seq)
            }
            Step::Follow => None,
        }
    }
}

/// What a message of the backend means for a slot.
enum Then {
    /// More is to come.
    Wait,
    ReadPresence(Option<Module>),
    Introspect(ApiTag, LoadCount),
    Known(Module),
    /// The backend doesn't tell.
    Unknown,
}

impl Learner {
    pub fn new(direct: &[u32]) -> Self {
        Learner {
            direct: direct.to_vec(),
            seq: INTROSPECT_SEQ,
            slots: BTreeMap::new(),
        }
    }

    /// When a step has waited too long.
    pub fn next_wake(&self) -> Option<Instant> {
        self.slots
            .values()
            .filter(|slot| slot.step.seq().is_some())
            .map(|slot| slot.until)
            .min()
    }

    /// Sends what the connections asked since, and gives up on what took too long. Called with the link up.
    pub fn step<C: Connect>(
        &mut self,
        routes: &MountRoutes,
        link: &mut BackendLink<C>,
        now: Instant,
    ) {
        let late: Vec<_> = self
            .slots
            .iter()
            .filter(|(_, slot)| slot.step.seq().is_some() && slot.until <= now)
            .map(|(path, _)| path.clone())
            .collect();
        for path in late {
            self.give_up(&path, routes, link, now);
        }
        let wanted = routes.with_inner(|inner| inner.wanted(&self.direct));
        let gone: Vec<_> = self
            .slots
            .iter()
            .filter(|(path, slot)| !wanted.iter().any(|w| w.path == **path && w.id == slot.id))
            .map(|(path, _)| path.clone())
            .collect();
        for path in gone {
            self.stop(&path, link, now);
        }
        for Wanted { path, id, question } in wanted {
            match self.slots.get_mut(&path) {
                None => {
                    let around = routes.with_inner(|inner| inner.around(&path));
                    let slot = Following {
                        id,
                        around,
                        question: question.unwrap_or_default(),
                        step: Step::Follow,
                        is_stale: false,
                        until: now + LEARN_TIMEOUT,
                    };
                    self.slots.insert(path.clone(), slot);
                    let seq = self.next_seq();
                    self.observe(&path, seq, true, link, now);
                    self.set_step(&path, Step::Observe(seq));
                }
                Some(slot)
                    if matches!(slot.step, Step::Follow)
                        && (question.is_some() || slot.is_stale) =>
                {
                    // without a question nobody waits: the answer counts for the last one
                    slot.question = question.unwrap_or(slot.question);
                    slot.until = now + LEARN_TIMEOUT;
                    self.read_presence(&path, None, link, now);
                }
                // the step under way ends first
                Some(_) => {}
            }
        }
    }

    /// Takes a message of the backend that answers none of the link's other requests.
    pub fn on_message<C: Connect>(
        &mut self,
        bytes: &[u8],
        routes: &MountRoutes,
        learn: &Learn,
        link: &mut BackendLink<C>,
        now: Instant,
    ) {
        let Ok(event) = Event::from_ww_bytes(bytes) else {
            return;
        };
        let answered = self
            .slots
            .iter_mut()
            .find(|(_, slot)| event.seq.0 != 0 && slot.step.seq() == Some(event.seq.0));
        let Some((path, slot)) = answered else {
            self.on_change(&event, routes, link, now);
            return;
        };
        let path = path.clone();
        let known = routes.with_inner(|inner| inner.slots.get(&path)?.module.clone());
        match slot.answered(&event, bytes, known, learn) {
            Then::Wait => {}
            Then::ReadPresence(learned) => self.read_presence(&path, learned, link, now),
            Then::Introspect(tag, load) => {
                let seq = self.next_seq();
                let kind = RequestKindOwned::Introspect.in_mount(tag);
                self.send(&path, None, seq, kind, link, now);
                let step = Step::Introspection {
                    seq,
                    tag,
                    load,
                    bytes: Vec::new(),
                    too_big: false,
                };
                self.set_step(&path, step);
            }
            Then::Known(module) => {
                slot.step = Step::Follow;
                let (id, question) = (slot.id, slot.question);
                routes.with_inner(|inner| inner.answer(&path, id, question, Some(module)));
            }
            Then::Unknown => self.give_up(&path, routes, link, now),
        }
    }

    /// Something happened to a level that is observed.
    fn on_change<C: Connect>(
        &mut self,
        event: &Event<'_>,
        routes: &MountRoutes,
        link: &mut BackendLink<C>,
        now: Instant,
    ) {
        let (level, is_over) = match &event.result {
            Ok(EventKind::PropertyUpdate { path, .. }) => (path, false),
            Ok(EventKind::StreamSideband {
                path,
                sideband: StreamSideband::Close,
            }) => (path, true),
            _ => return,
        };
        let level: Result<Vec<u32>, _> = level.iter().map(|id| id.map(|id| id.get().0)).collect();
        let Ok(level) = level else {
            return;
        };
        let start = self.direct.len();
        let of = |path: &[u32]| path[start..path.len() - 1] == *level;
        let Some((path, slot)) = self.slots.iter_mut().find(|(path, _)| of(path)) else {
            return;
        };
        if is_over {
            let path = path.clone();
            self.give_up(&path, routes, link, now);
        } else {
            slot.is_stale = true;
        }
    }

    fn next_seq(&mut self) -> u32 {
        self.seq = self.seq.checked_add(1).unwrap_or(INTROSPECT_SEQ + 1);
        self.seq
    }

    fn set_step(&mut self, path: &[u32], step: Step) {
        if let Some(slot) = self.slots.get_mut(path) {
            slot.step = step;
        }
    }

    fn read_presence<C: Connect>(
        &mut self,
        path: &[u32],
        learned: Option<Module>,
        link: &mut BackendLink<C>,
        now: Instant,
    ) {
        let seq = self.next_seq();
        self.send(path, Some(PRESENCE), seq, RequestKindOwned::Read, link, now);
        if let Some(slot) = self.slots.get_mut(path) {
            slot.is_stale = false;
            slot.step = Step::Presence(seq, learned);
        }
    }

    /// Observes the presence of the slot whose `api` is at `path`, or stops it.
    fn observe<C: Connect>(
        &self,
        path: &[u32],
        seq: u32,
        on: bool,
        link: &mut BackendLink<C>,
        now: Instant,
    ) {
        let entry = ObserveEntry {
            index: ResourceIndex::new(UNib32(PRESENCE)),
            mode: ObserveMode::OnChange {
                min: Micros::new(UNib32(0)),
            },
        };
        let cfg = ObserveRequestOwned {
            entries: if on { vec![entry] } else { vec![] },
            patch: false,
            budget: None,
        };
        let kind = RequestKindOwned::Observe { cfg: Box::new(cfg) };
        let level = path.len() - 1;
        self.send_at(path, &path[..level], seq, kind, link, now);
    }

    /// The backend doesn't tell what the slot has.
    fn give_up<C: Connect>(
        &mut self,
        path: &[u32],
        routes: &MountRoutes,
        link: &mut BackendLink<C>,
        now: Instant,
    ) {
        if let Some(slot) = self.slots.get(path) {
            let (id, question) = (slot.id, slot.question);
            routes.with_inner(|inner| inner.answer(path, id, question, None));
        }
        self.stop(path, link, now);
    }

    /// Follows the slot no more.
    fn stop<C: Connect>(&mut self, path: &[u32], link: &mut BackendLink<C>, now: Instant) {
        // nobody waits for the answer
        self.observe(path, 0, false, link, now);
        self.slots.remove(path);
    }

    /// Sends `kind` to the `api` of the slot at `path`, or to `item` of the slot itself.
    fn send<C: Connect>(
        &self,
        path: &[u32],
        item: Option<u32>,
        seq: u32,
        kind: RequestKindOwned,
        link: &mut BackendLink<C>,
        now: Instant,
    ) {
        let mut to = path.to_vec();
        if let (Some(item), Some(last)) = (item, to.last_mut()) {
            *last = item;
        }
        self.send_at(path, &to, seq, kind, link, now);
    }

    /// Sends `kind` to the front's path `to`, for the slot at `path`.
    fn send_at<C: Connect>(
        &self,
        path: &[u32],
        to: &[u32],
        seq: u32,
        kind: RequestKindOwned,
        link: &mut BackendLink<C>,
        now: Instant,
    ) {
        let around = self.slots.get(path).map(|slot| slot.around.as_slice());
        let kind = around
            .unwrap_or_default()
            .iter()
            .rev()
            .fold(kind, |kind, tag| kind.in_mount(*tag));
        let request = RequestOwned {
            seq: UVlq32Backfill(seq),
            priority: Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKindOwned::Absolute {
                path: paths(&to[self.direct.len()..]),
            },
            kind,
        };
        let bytes = request
            .to_ww_bytes_owned()
            .expect("a request without user data serializes");
        link.send(&bytes, now);
    }
}

impl Following {
    /// What to do after `event`, the answer to the step's request. `known` is what the slot had so far.
    fn answered(
        &mut self,
        event: &Event<'_>,
        bytes: &[u8],
        known: Option<Module>,
        learn: &Learn,
    ) -> Then {
        let value = match &event.result {
            Ok(EventKind::Value { data }) => Some(data.0),
            _ => None,
        };
        match &mut self.step {
            Step::Observe(_) => {
                let granted = value.and_then(|value| ObserveGranted::from_ww_bytes(value).ok());
                match granted {
                    Some(granted) if granted.entries.iter().next().is_some() => {
                        Then::ReadPresence(None)
                    }
                    // without changes told, nobody would know when the module goes
                    _ => Then::Unknown,
                }
            }
            Step::Presence(_, learned) => {
                let presence =
                    value.and_then(|value| MountPresenceOwned::from_ww_bytes_owned(value).ok());
                let Some((tag, load)) = presence.as_ref().and_then(named) else {
                    return Then::Unknown;
                };
                let same = [learned.take(), known]
                    .into_iter()
                    .flatten()
                    .find(|module| module.tag == tag);
                match same {
                    Some(module) => Then::Known(Module { load, ..module }),
                    None => Then::Introspect(tag, load),
                }
            }
            Step::Introspection {
                seq,
                tag,
                load,
                bytes: received,
                too_big,
            } => match introspection_part(bytes, *seq) {
                Part::Chunk(chunk) => {
                    if received.len() + chunk.len() <= INTROSPECTION_LEN_MAX {
                        received.extend_from_slice(chunk);
                    } else {
                        *too_big = true;
                    }
                    Then::Wait
                }
                Part::End if *too_big || received.is_empty() => Then::Unknown,
                Part::End => match learn(received) {
                    Some(api) => Then::ReadPresence(Some(Module {
                        api: Arc::new(api),
                        tag: *tag,
                        load: *load,
                    })),
                    None => Then::Unknown,
                },
                Part::Other => Then::Wait,
            },
            Step::Follow => Then::Wait,
        }
    }
}

/// What names the module of a slot with this presence. `None` for an empty slot, and for one whose requests name no API:
/// a decision on one of them wouldn't hold for the module that serves it.
fn named(presence: &MountPresenceOwned) -> Option<(ApiTag, LoadCount)> {
    match presence {
        MountPresenceOwned::Up {
            hash,
            load: Some(load),
            ..
        } => Some((ApiTag::of_owned(hash)?, *load)),
        _ => None,
    }
}
