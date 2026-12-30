//! Levels armed through the trait `Arming` (SRV-122): the API declares what the device does with them, the property
//! `state` of the trait shows who has one, and the answer to a late ping says how the device ended an arming.

use super::{
    ArmingView, EVENTS, EventView, LastView, LevelView, Node, Promise, Promised, TermsView,
    name_from, value_text,
};
use crate::cmd::guard::Guard;
use anyhow::{Context, Result};
use wire_weaver_client::ww_arming::{ArmState, EndRecord, Ended, Steps};
use wire_weaver_client::ww_client_server::PathKind;
use wire_weaver_client::ww_self::SafeEvent;
use wire_weaver_client::{ArmingLoss, Commander, DynResource, Error, declared_safe};

/// Shown where a person may choose that the outputs stay on: the device tells it only a program that arms the level.
const NO_CHOICE: &str =
    "whether a person chose to keep the outputs on without a program; `ww arm` says it";

/// Shown where the device leaves the property `state` out.
const NO_STATE: &str = "who has the level and how its last arming ended";

/// Whether `what` of [ArmingView::not_shown] is about who has the level.
pub(super) fn is_state(what: &str) -> bool {
    what != NO_CHOICE
}

fn ended_word(why: Ended) -> &'static str {
    match why {
        Ended::Closed => "closed",
        Ended::TimeOver => "time over",
        Ended::Lost => "lost",
        Ended::Stopped => "stopped by a person",
        Ended::Left => "left on",
        Ended::GoingDown => "going down",
        Ended::Start => "start",
        _ => "ended for a reason this ww does not know",
    }
}

fn progress_word(end: &EndRecord) -> &'static str {
    match (end.done, end.steps) {
        (false, _) => "still acting",
        (true, Steps::Fine) => "done",
        (true, Steps::Failed) => "a step failed",
        (true, Steps::Late) => "the steps took too long",
        (true, _) => "unknown",
    }
}

/// The values the API declares for each event.
fn events(level: &DynResource) -> Result<Vec<EventView>> {
    let declared = declared_safe(level)?;
    let views = EVENTS.iter().map(|(_, event, name)| {
        let writes = declared.iter().filter(|safe| safe.event == *event);
        let writes = writes.map(|safe| {
            let value = match &safe.value {
                Ok(known) => value_text(&safe.property, &known.bytes),
                Err(_) => safe.text.clone(),
            };
            format!("{} = {value}", name_from(level, &safe.property))
        });
        EventView {
            event: *name,
            writes: writes.collect(),
            from_api: true,
        }
    });
    Ok(views.collect())
}

/// Who has the level, `None` when the device doesn't show it.
async fn state(arming: &DynResource, cmd: &Commander) -> Result<Option<ArmState>> {
    if !arming.children().iter().any(|item| item.ident == "state") {
        return Ok(None);
    }
    let state = arming.child("state")?;
    if state.is_omitted() {
        return Ok(None);
    }
    let path = PathKind::absolute(state.index_chain());
    let state = cmd.prepare_read::<ArmState>(path).read().await;
    state
        .map(Some)
        .with_context(|| format!("reading '{}.state'", arming.path()))
}

/// Fills `view` with what the API declares of the level at `node`, and with what the device shows of its `arming`.
pub(super) async fn fill(
    view: &mut LevelView,
    node: &Node,
    arming: &DynResource,
    cmd: &Commander,
) -> Result<()> {
    view.events = events(&node.resource)?;
    let hold = node.decl.as_ref().and_then(|decl| decl.hold);
    view.terms = hold.map(|hold| TermsView {
        required: hold.required,
        time_ms: hold.time.get().0,
        time_max_ms: hold.longest().get().0,
        keep_going_allowed: hold.keep_going,
        keeps_going: false,
    });
    let mut shown = ArmingView::default();
    if hold.is_some_and(|hold| hold.keep_going) {
        shown.not_shown.push(NO_CHOICE);
    }
    match state(arming, cmd).await? {
        None => shown.not_shown.push(NO_STATE),
        Some(ArmState::Free) => {}
        Some(ArmState::Armed { by, time, ago }) => {
            view.holder = Some(by.as_str().to_owned());
            shown.time_ms = Some(time.get().0);
            shown.ago_ms = Some(ago.get().0);
        }
        Some(ArmState::Ended { by, ago, end }) => {
            shown.last_kept = end.kept;
            view.last = Some(LastView {
                event: ended_word(end.why),
                who: by.as_str().to_owned(),
                ago_ms: ago.get().0,
                progress: progress_word(&end),
                failed: vec![],
                failed_more: end.failed.get().0,
            });
        }
        Some(_) => shown
            .not_shown
            .push("the state of the level, which this ww does not know"),
    }
    view.arming = Some(shown);
    Ok(())
}

/// The values the API declares for a lost program at `nodes`.
pub(super) fn promises(nodes: &[Node]) -> Result<Vec<Promise>> {
    let mut promised = vec![];
    for node in nodes.iter().filter(|node| node.declares()) {
        for safe in declared_safe(&node.resource)? {
            if safe.event != SafeEvent::Lost {
                continue;
            }
            let value = match safe.value {
                Ok(known) => Promised::Known(known.bytes),
                Err(e) => Promised::Unknown {
                    text: safe.text,
                    why: e.why().to_owned(),
                },
            };
            promised.push(Promise {
                property: safe.property,
                value,
            });
        }
    }
    Ok(promised)
}

/// What went wrong when the time of `guard` was over: the device says it in its answer to one more ping. A ping never
/// arms a level again.
pub(super) async fn problems(guard: &Guard, name: &str) -> Result<Vec<String>> {
    let lost = match guard.alive().await {
        Err(Error::ArmingLost(lost)) => lost,
        Err(e) => {
            return Err(e).with_context(|| format!("asking how the arming of '{name}' ended"));
        }
        Ok(()) => {
            return Ok(vec![format!(
                "{name}: the device did not end the arming after {} ms without a ping",
                guard.time().get()
            )]);
        }
    };
    let ArmingLoss::Ended(end) = lost.why() else {
        return Ok(vec![format!("{name}: not proven: {lost}")]);
    };
    Ok(end_problems(end, name))
}

fn end_problems(end: &EndRecord, name: &str) -> Vec<String> {
    let mut problems = vec![];
    if end.why != Ended::TimeOver {
        problems.push(format!(
            "{name}: the arming did not end by its time: {}",
            ended_word(end.why)
        ));
    }
    if end.kept {
        problems.push(format!("{name}: the device kept the outputs as they were"));
    }
    if !end.done || end.steps != Steps::Fine {
        problems.push(format!("{name}: {}", progress_word(end)));
    }
    match end.failed.get().0 {
        0 => {}
        failed => problems.push(format!(
            "{name}: {failed} safe values were not written, which the device does not name"
        )),
    }
    problems
}
