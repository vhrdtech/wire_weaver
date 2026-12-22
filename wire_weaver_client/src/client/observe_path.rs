//! Observing a device's properties by path (CLT-111), the client's part of
//! [PathOp::Observe](wire_weaver::by_path::PathOp::Observe): one more observer of the level's one subscription
//! ([crate::observe]), its updates decoded from the API's model as a dynamic observer's are (TOOL-11) and given out as
//! the bytes of each value. It gets only the properties it asked for, whatever else the level's observers have.

use crate::client::dyn_observe::{DynConfig, DynUpdate, LevelSchema, ValueBytes};
use crate::client::keyed::as_ref;
use crate::client::observe::{
    self as host, ObserveEvent, Observer, RawUpdate, check_samples_taken,
};
use crate::{Commander, StreamError};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use wire_weaver::CallContext;
use wire_weaver::by_path::{ByPath, level_at};
use wire_weaver::call::{self, ItemStream};
use wire_weaver::observe::{
    Observation, ObserveEnd, ObserveMode, ObserveProperty, ObserveRefusal, ObserveRefused, Observed,
};
use wire_weaver::prelude::UNib32;
use ww_client_server::{PathKindOwned, ResourceIndex};
use ww_self::ApiLevelOwned;

/// Observes `properties` of the trait level at `path` of the device's API.
pub(crate) async fn observe(
    cmd: &Commander,
    cx: &CallContext,
    path: &[u32],
    properties: Vec<ObserveProperty>,
) -> Result<Observation, call::Error> {
    let Some(api) = cmd.api() else {
        return Err(call::Error::unimplemented(
            "the device's API isn't known, and observing by path decodes its updates with it",
        ));
    };
    let Some(level) = level_at(&api, path) else {
        return Err(call::Error::unimplemented(format!(
            "no trait level at the path {path:?}; one past a mount slot is observed through a view of the slot"
        )));
    };
    let schema = LevelSchema::of(api.clone(), level)?;
    let mut asked = Asked::default();
    for property in properties {
        asked.add(cmd, level, &schema, property);
    }
    if asked.entries.is_empty() {
        return Ok(Observation {
            granted: vec![],
            refused: asked.refused,
            updates: Box::pin(futures_lite::stream::empty()),
        });
    }
    let kind = PathKindOwned::Absolute {
        path: path
            .iter()
            .map(|&id| ResourceIndex::new(UNib32(id)))
            .collect(),
    };
    let mut prepared = cmd
        .prepare_observe::<DynUpdate, DynUpdate>(
            as_ref(&kind),
            DynConfig(asked.entries.clone()),
            Some,
        )
        .with_last();
    if let Some(deadline) = cx.deadline {
        prepared = prepared.timeout(Duration::from_millis(deadline.get().into()));
    }
    let mut observer = prepared.subscribe().await?;
    let applied = observer.granted().ok_or_else(|| {
        call::Error::internal("subscribed, but what the device applies isn't known")
    })?;
    let granted = asked.granted(&applied);
    let mut updates = Updates {
        wanted: granted.iter().map(|property| property.index).collect(),
        pending: VecDeque::new(),
        seed: observer.take_seed(),
        observer,
        schema,
    };
    updates.start()?;
    Ok(Observation {
        updates: match granted.is_empty() {
            true => Box::pin(futures_lite::stream::empty()),
            false => updates.into_stream(),
        },
        granted,
        refused: asked.refused,
    })
}

/// What a request asks for, sorted out before the device sees it.
#[derive(Default)]
struct Asked {
    /// Every index listed so far.
    seen: Vec<u32>,
    /// What the device is asked for.
    entries: BTreeMap<u32, host::ObserveMode>,
    refused: Vec<ObserveRefused>,
}

impl Asked {
    fn add(
        &mut self,
        cmd: &Commander,
        level: &ApiLevelOwned,
        schema: &LevelSchema,
        property: ObserveProperty,
    ) {
        let ObserveProperty { index, mode } = property;
        let samples = matches!(mode, ObserveMode::Samples { .. });
        let mode = host::ObserveMode::from(mode);
        let taken = || {
            schema.batched_indices().any(|batched| batched == index)
                && check_samples_taken(cmd.image_facts(), &BTreeMap::from([(index, mode)])).is_ok()
        };
        let reason = if self.seen.contains(&index) {
            ObserveRefusal::Duplicate
        } else if !level.items.iter().any(|item| item.id.0 == index) {
            ObserveRefusal::NoSuchIndex
        } else if !schema.props().iter().any(|(id, ..)| *id == index) {
            ObserveRefusal::NotObservable
        } else if mode == host::ObserveMode::Off || (samples && !taken()) {
            ObserveRefusal::ModeNotSupported
        } else {
            self.seen.push(index);
            self.entries.insert(index, mode);
            return;
        };
        self.seen.push(index);
        self.refused.push(ObserveRefused { index, reason });
    }

    /// The properties asked for that the device applies, the others added to the refused ones.
    fn granted(&mut self, applied: &host::Granted<DynConfig>) -> Vec<ObserveProperty> {
        let mut granted = vec![];
        for &index in self.entries.keys() {
            let mode = applied.modes.0.get(&index).copied();
            match mode.map(ObserveMode::try_from) {
                Some(Ok(mode)) => granted.push(ObserveProperty { index, mode }),
                // off, or a mode from a newer device
                Some(Err(_)) | None => self.refused.push(ObserveRefused {
                    index,
                    reason: refusal(applied, index),
                }),
            }
        }
        granted
    }
}

/// Why the device doesn't apply what was asked for the property at `index`.
fn refusal(applied: &host::Granted<DynConfig>, index: u32) -> ObserveRefusal {
    let refused = applied.refused.iter().find(|r| r.index.get().0 == index);
    match refused.map(|r| r.reason) {
        Some(host::ObserveRefusal::NoSuchIndex) => ObserveRefusal::NoSuchIndex,
        Some(host::ObserveRefusal::NotObservable) => ObserveRefusal::NotObservable,
        _ => ObserveRefusal::ModeNotSupported,
    }
}

/// The updates of an observation, from the level's.
struct Updates {
    observer: Observer<DynUpdate, DynUpdate>,
    schema: LevelSchema,
    /// The properties granted: nothing else of the level is given out.
    wanted: Vec<u32>,
    seed: Vec<(u32, Arc<RawUpdate>)>,
    /// Decoded, not given out yet.
    pending: VecDeque<Observed>,
}

impl Updates {
    /// Queues the value now of each property that others observed before: its newest one.
    fn start(&mut self) -> Result<(), call::Error> {
        for (index, raw) in std::mem::take(&mut self.seed) {
            if !self.wanted.contains(&index) {
                continue;
            }
            let times = raw.sample_times.as_deref();
            let values = self
                .schema
                .value_bytes(&raw.data, times, raw.t, |id| id == index)
                .map_err(not_decoded)?;
            self.pending
                .extend(values.into_iter().next_back().map(observed));
        }
        Ok(())
    }

    fn into_stream(self) -> ItemStream<Observed> {
        Box::pin(futures_lite::stream::unfold(
            Some(self),
            |updates| async move {
                let mut updates = updates?;
                match updates.next().await {
                    Ok(last @ Observed::Ended(_)) => Some((Ok(last), None)),
                    Ok(item) => Some((Ok(item), Some(updates))),
                    Err(e) => Some((Err(e), None)),
                }
            },
        ))
    }

    async fn next(&mut self) -> Result<Observed, call::Error> {
        loop {
            if let Some(item) = self.pending.pop_front() {
                return Ok(item);
            }
            let update = match self.observer.recv_event().await {
                Ok(ObserveEvent::Update(update)) => update,
                Ok(ObserveEvent::Dropped { events }) => {
                    return Ok(Observed::Missed { updates: events });
                }
                Ok(ObserveEvent::Disconnected) => return Ok(Observed::Disconnected),
                Ok(ObserveEvent::Resumed) => return Ok(Observed::Resumed),
                Ok(ObserveEvent::Ended) => return Ok(Observed::Ended(ObserveEnd::LevelGone)),
                Err(StreamError::Closed) => return Ok(Observed::Ended(ObserveEnd::DeviceGone)),
                Err(e) => return Err(e.into()),
            };
            if update.missed > 0 {
                self.pending.push_back(Observed::Missed {
                    updates: update.missed.into(),
                });
            }
            let times = update.sample_times.as_deref();
            let wanted = &self.wanted;
            let values = self
                .schema
                .value_bytes(&update.value.data, times, update.t, |id| {
                    wanted.contains(&id)
                })
                .map_err(not_decoded)?;
            self.pending.extend(values.into_iter().map(observed));
        }
    }
}

fn observed(value: ValueBytes) -> Observed {
    Observed::Value {
        index: value.index,
        t: value.t,
        value: value.value,
    }
}

fn not_decoded(e: anyhow::Error) -> call::Error {
    call::Error::internal(format!("a property update isn't decoded: {e:#}"))
}
