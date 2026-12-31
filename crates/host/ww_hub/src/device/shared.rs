//! What the clients of a device share: one stream on the device for all who opened it, and one observe of a trait level
//! for what all of them observe there.

use std::collections::BTreeMap;

use wire_weaver_client::adopt::LinkResidualOwned;
use wire_weaver_client::ww_client_server::observe::{
    Budget, ObserveEntry, ObserveMode, ObserveRequestOwned,
};
use wire_weaver_client::ww_client_server::{Priority, Request, RequestKindOwned, StreamSideband};
use ww_device::ww_link::Kind;

use super::{HUB_ITSELF, Purpose, State, WAITING_MAX};
use crate::envelope::{self, Op};
use crate::in_slot::{Spot, Tags};

/// A stream at one path, opened on the device.
#[derive(Default)]
pub(super) struct Stream {
    /// Clients that opened it, in order: the first one's acknowledgements and resend requests go to the device
    pub(super) subs: Vec<u32>,
    /// The device's answer to the open (after its seq), for the clients that open it later
    pub(super) opened: Option<Vec<u8>>,
    /// An open is on its way to the device
    pub(super) opening: bool,
    /// Opens that wait for its answer: client and request
    pub(super) waiting: Vec<(u32, Vec<u8>)>,
    /// The API it is of, where it is in a mount slot. More than one only after a handover from a program that still had
    /// a handle of a module that is gone: the device has the stream open in one of them
    pub(super) tags: Vec<Tags>,
}

impl Stream {
    /// Whether a request built for `tags` can be about this stream.
    pub(super) fn is_of(&self, tags: &Tags) -> bool {
        self.tags.contains(tags)
    }

    /// Where the device may have it open, the stream being at `path`.
    pub(super) fn spots(&self, path: &[u32]) -> impl Iterator<Item = Spot> {
        self.tags.iter().map(|tags| Spot {
            path: path.to_vec(),
            tags: tags.clone(),
        })
    }

    /// Whether only `tunnel` has it, and the hub can't tell of which API it is.
    fn is_unsure_of(&self, tunnel: u32) -> bool {
        self.tags.len() > 1 && self.subs == [tunnel] && !self.opening && self.waiting.is_empty()
    }

    /// Whether `tunnel` is the first client, or there is none.
    pub(super) fn is_first(&self, tunnel: u32) -> bool {
        self.subs.first().is_none_or(|first| *first == tunnel)
    }

    fn join(&mut self, tunnel: u32) {
        if !self.subs.contains(&tunnel) {
            self.subs.push(tunnel);
        }
    }
}

/// Observed properties of one trait level in one API: what each client asked for.
#[derive(Default)]
pub(super) struct Level {
    /// Per client: settings by resource index, with when they were set (the later setting of a property wins)
    pub(super) entries: BTreeMap<u32, BTreeMap<u32, (u64, ObserveEntry)>>,
    budgets: BTreeMap<u32, Option<Budget>>,
    /// The API it is of, where it is in a mount slot
    pub(super) tags: Tags,
    /// The stamp of the last request about it
    asked: u64,
    /// The device said last that this API is mounted, or the level was handed over
    is_mounted: bool,
}

impl Level {
    pub(super) fn apply(&mut self, tunnel: u32, cfg: &ObserveRequestOwned, stamp: u64) {
        let own = self.entries.entry(tunnel).or_default();
        if !cfg.patch {
            own.clear();
        }
        for e in &cfg.entries {
            if matches!(e.mode, ObserveMode::Off) {
                own.remove(&e.index.get().0);
            } else {
                own.insert(e.index.get().0, (stamp, *e));
            }
        }
        if own.is_empty() {
            self.entries.remove(&tunnel);
            self.budgets.remove(&tunnel);
        } else {
            self.budgets.insert(tunnel, cfg.budget);
        }
    }

    pub(super) fn remove(&mut self, tunnel: u32) -> bool {
        self.budgets.remove(&tunnel);
        self.entries.remove(&tunnel).is_some()
    }

    /// Every client's properties, each with its latest setting, the largest budget asked for.
    pub(super) fn merged(&self) -> ObserveRequestOwned {
        let mut merged: BTreeMap<u32, (u64, ObserveEntry)> = BTreeMap::new();
        for own in self.entries.values() {
            for (index, (stamp, e)) in own {
                match merged.get(index) {
                    Some((s, _)) if s > stamp => {}
                    _ => {
                        merged.insert(*index, (*stamp, *e));
                    }
                }
            }
        }
        ObserveRequestOwned {
            entries: merged.into_values().map(|(_, e)| e).collect(),
            patch: false,
            budget: self.budgets.values().flatten().copied().max(),
        }
    }

    pub(super) fn tunnels(&self) -> impl Iterator<Item = u32> + '_ {
        self.entries.keys().copied()
    }
}

impl State {
    /// Client `tunnel` handed its link to the hub: its open streams and what it observes go on.
    pub(super) fn goes_on_with(&mut self, tunnel: u32, link: LinkResidualOwned) {
        let plain = link.streams.into_iter().map(|path| (path, vec![]));
        let in_slots = link.streams_in_slots.into_iter().map(|s| (s.path, s.tags));
        for (path, tags) in plain.chain(in_slots) {
            let stream = self.streams.entry(path).or_default();
            stream.join(tunnel);
            let tags = Tags::from(tags);
            if !stream.is_of(&tags) {
                stream.tags.push(tags);
            }
        }
        for request in link.observed {
            if let Op::Observe(spot, cfg) = envelope::classify(&request) {
                self.observes(tunnel, &spot, &cfg);
                let levels = self.observed.get_mut(&spot.path);
                for level in levels.into_iter().flatten() {
                    level.is_mounted |= level.tags == spot.tags;
                }
            }
        }
    }

    pub(super) fn stream_open(
        &mut self,
        id: u32,
        seq: u32,
        bytes: Vec<u8>,
        spot: Spot,
    ) -> Result<(), ()> {
        let Some((_, rest)) = envelope::split_seq(&bytes) else {
            return Ok(());
        };
        let known = self.streams.get(&spot.path);
        let is_other = known.is_some_and(|stream| !stream.is_of(&spot.tags));
        if (is_other || known.is_none())
            && let Some(waiting) = self.opens_alone(id, &spot)
        {
            // a second open would start the stream again for the client that is about to have it
            if waiting.iter().filter(|(t, _)| *t == id).count() < WAITING_MAX {
                waiting.push((id, bytes));
            } else {
                self.cut(id);
            }
            return Ok(());
        }
        if is_other {
            // the device knows which API is mounted now
            return self.forward(id, seq, rest, Purpose::StreamAlone(spot, vec![]));
        }
        let new = || Stream {
            tags: vec![spot.tags.clone()],
            ..Default::default()
        };
        let stream = self.streams.entry(spot.path.clone()).or_insert_with(new);
        let alone = stream.subs.iter().all(|t| *t == id);
        if alone || (stream.opened.is_none() && !stream.opening) {
            // the first, or the only one (a reopen, a resume): the device's own
            stream.join(id);
            stream.opening = true;
            return self.forward(id, seq, rest, Purpose::StreamOpen(spot));
        }
        if stream.opening {
            if stream.waiting.iter().filter(|(t, _)| *t == id).count() < WAITING_MAX {
                stream.waiting.push((id, bytes));
            } else {
                self.cut(id);
            }
            return Ok(());
        }
        stream.join(id);
        if let (Some(opened), Some(queue)) = (&stream.opened, self.tunnels.get(&id))
            && seq != 0
        {
            queue.push(Kind::Data2, envelope::with_seq(seq, opened));
        }
        Ok(())
    }

    /// The opens that wait for another client than `id` to open the stream at `spot` alone, `None` when none does.
    fn opens_alone(&mut self, id: u32, spot: &Spot) -> Option<&mut Vec<(u32, Vec<u8>)>> {
        let others = self.pending.values_mut().filter(|p| p.tunnel != id);
        let mut waiting = others.filter_map(|pending| match &mut pending.purpose {
            Purpose::StreamAlone(to, waiting) if to == spot => Some(waiting),
            _ => None,
        });
        waiting.next()
    }

    /// Client `id` closes its stream: `rest`, after the seq, goes to the device when nobody else reads it.
    pub(super) fn stream_close(
        &mut self,
        id: u32,
        seq: u32,
        rest: &[u8],
        spot: &Spot,
    ) -> Result<(), ()> {
        let mut waiting = vec![];
        let mut unopened = vec![];
        for pending in self.pending.values_mut() {
            let Purpose::StreamAlone(to, others) = &mut pending.purpose else {
                continue;
            };
            if to != spot {
                continue;
            }
            if pending.tunnel == id {
                waiting.append(others);
                // closed by the time the hub hears that it opened
                pending.purpose = Purpose::Shared;
            } else {
                unopened.extend(others.extract_if(.., |(t, _)| *t == id));
            }
        }
        for (_, open) in unopened {
            // closed before it was asked for
            if let Some((seq, _)) = envelope::split_seq(&open) {
                self.answer_written(id, seq);
            }
        }
        let stream = self.streams.get_mut(&spot.path);
        let forward = match stream.filter(|stream| stream.is_of(&spot.tags)) {
            // another API's, or not opened through the hub's accounting (e.g. by a trait path): as it is
            None => !self.is_awaited(spot),
            Some(stream) if stream.is_unsure_of(id) => {
                // the device refuses it if it is of a module that is gone: the other one stays open then
                stream.tags.retain(|tags| *tags != spot.tags);
                true
            }
            Some(stream) => {
                stream.subs.retain(|t| *t != id);
                let last = stream.subs.is_empty() && !stream.opening && stream.waiting.is_empty();
                if last {
                    self.streams.remove(&spot.path);
                }
                last
            }
        };
        if forward {
            self.forward(id, seq, rest, Purpose::Shared)?;
        } else {
            self.answer_written(id, seq);
        }
        // after the close: it would end theirs too
        self.ask_again(waiting);
        Ok(())
    }

    /// The device answered a stream open of `tunnel` (`None`: with an error, or not at all).
    pub(super) fn opened(&mut self, tunnel: u32, spot: Spot, opened: Option<Vec<u8>>) {
        let known = self.streams.get(&spot.path);
        if known.is_some_and(|stream| !stream.is_of(&spot.tags)) {
            // a stream of another API took its place meanwhile
            if let Some(opened) = opened {
                self.opened_alone(tunnel, spot, opened);
            }
            return;
        }
        let Some(stream) = self.streams.get_mut(&spot.path) else {
            return;
        };
        stream.opening = false;
        let waiting = std::mem::take(&mut stream.waiting);
        let is_open_elsewhere = stream.tags.len() > 1 && stream.is_first(tunnel);
        match opened {
            Some(opened) => {
                stream.tags = vec![spot.tags.clone()];
                stream.opened = Some(opened);
            }
            None if is_open_elsewhere => {
                // the one who handed it over: it may have it open for the other API
                stream.tags.retain(|tags| *tags != spot.tags);
            }
            None => {
                stream.subs.retain(|t| *t != tunnel);
                if stream.subs.is_empty() {
                    stream.opened = None;
                }
            }
        }
        if stream.subs.is_empty() && waiting.is_empty() {
            // its client left before the answer
            let open: Vec<Spot> = match stream.opened.is_some() || is_open_elsewhere {
                true => stream.spots(&spot.path).collect(),
                false => vec![],
            };
            self.streams.remove(&spot.path);
            for spot in open {
                self.close_stream(&spot);
            }
        }
        self.ask_again(waiting);
    }

    /// The device opened a stream for `tunnel` in the API of `spot`, so that one is mounted: a stream the hub knew
    /// there in another API is over.
    pub(super) fn opened_alone(&mut self, tunnel: u32, spot: Spot, opened: Vec<u8>) {
        let known = self.streams.get(&spot.path);
        let is_shared = known.is_some_and(|stream| stream.is_of(&spot.tags));
        let before = match is_shared {
            true => None,
            false => self.streams.remove(&spot.path),
        };
        if self.tunnels.contains_key(&tunnel) {
            let stream = self.streams.entry(spot.path).or_default();
            stream.tags = vec![spot.tags];
            stream.join(tunnel);
            stream.opened = Some(opened);
        } else if !is_shared && !self.is_awaited(&spot) {
            // its client left before the answer
            self.close_stream(&spot);
        }
        if let Some(before) = before {
            self.ask_again(before.waiting);
        }
    }

    /// The device ended the stream at `path`: the next open goes to the device again. One on its way there already stays,
    /// with the clients that wait for its answer. Returns who had the stream, `None` when the hub knows of none.
    pub(super) fn stream_ended(&mut self, path: &[u32]) -> Option<Vec<u32>> {
        let pending = self.pending.values();
        let opens = pending.filter_map(|pending| match &pending.purpose {
            Purpose::StreamOpen(spot) if spot.path == path => Some((pending.tunnel, &spot.tags)),
            _ => None,
        });
        let opens: Vec<(u32, &Tags)> = opens.collect();
        let stream = self.streams.get_mut(path)?;
        let had = stream.subs.clone();
        if opens.is_empty() {
            let waiting = std::mem::take(&mut stream.waiting);
            self.streams.remove(path);
            self.ask_again(waiting);
            return Some(had);
        }
        stream.opened = None;
        stream.opening = true;
        stream.subs.retain(|t| opens.iter().any(|(id, _)| id == t));
        // it is open in no other API any more
        stream
            .tags
            .retain(|tags| opens.iter().any(|(_, of)| *of == tags));
        Some(had)
    }

    /// Opens that waited for the answer to another one: answered from the cache now, or the next one opens the stream.
    pub(super) fn ask_again(&mut self, waiting: Vec<(u32, Vec<u8>)>) {
        for (tunnel, bytes) in waiting {
            if self.request(tunnel, bytes).is_err() {
                return;
            }
        }
    }

    /// Whether a client is about to open the stream at `spot` alone: a close for another one would end it too.
    fn is_awaited(&self, spot: &Spot) -> bool {
        self.pending.values().any(|pending| {
            matches!(&pending.purpose, Purpose::StreamAlone(to, _) if to == spot)
                && self.tunnels.contains_key(&pending.tunnel)
        })
    }

    /// Closes a stream on the device that nobody reads any more, as its client would have.
    pub(super) fn close_stream(&mut self, spot: &Spot) {
        let sideband = StreamSideband::Close;
        let kind = RequestKindOwned::StreamSideband { sideband };
        if let Some(close) = spot.request(Priority::NORMAL, kind) {
            // only queued here: an event loop that is gone is noticed when it is sent
            _ = self.send_own(close);
        }
    }

    /// The observe in `bytes` of client `id`: goes to the device with what the other clients observe there.
    pub(super) fn observe(
        &mut self,
        id: u32,
        seq: u32,
        bytes: &[u8],
        spot: Spot,
        cfg: &ObserveRequestOwned,
    ) -> Result<(), ()> {
        let cfg = Box::new(self.observes(id, &spot, cfg));
        let priority = Request::peek_priority(bytes).unwrap_or_default();
        // the device answers what it grants for all of them
        let merged = spot.request(priority, RequestKindOwned::Observe { cfg });
        let request = merged.as_deref().unwrap_or(bytes);
        let Some((_, rest)) = envelope::split_seq(request) else {
            return Ok(());
        };
        // the hub has to hear whether the API is still mounted, also when the client doesn't ask
        let (id, seq) = match seq == 0 && !spot.tags.is_empty() {
            true => (HUB_ITSELF, 1),
            false => (id, seq),
        };
        self.forward(id, seq, rest, Purpose::Observe(spot, self.stamp))
    }

    /// Notes what `tunnel` observes at `spot`. Returns what all clients observe there in the same API.
    pub(super) fn observes(
        &mut self,
        tunnel: u32,
        spot: &Spot,
        cfg: &ObserveRequestOwned,
    ) -> ObserveRequestOwned {
        self.stamp += 1;
        let levels = self.observed.entry(spot.path.clone()).or_default();
        let known = levels.iter().position(|level| level.tags == spot.tags);
        let at = known.unwrap_or(levels.len());
        if known.is_none() {
            levels.push(Level {
                tags: spot.tags.clone(),
                ..Default::default()
            });
        }
        let level = &mut levels[at];
        level.asked = self.stamp;
        level.apply(tunnel, cfg, self.stamp);
        let merged = level.merged();
        if level.entries.is_empty() {
            levels.remove(at);
        }
        if levels.is_empty() {
            self.observed.remove(&spot.path);
        }
        merged
    }

    /// The device answered the observe with `stamp` at `spot`, which says whether that API is mounted there: nothing
    /// observes the level in another one any more.
    pub(super) fn observe_answered(&mut self, spot: &Spot, stamp: u64, event: &[u8]) {
        let (is_ok, is_changed) = (envelope::is_ok(event), envelope::is_mount_changed(event));
        let Some(levels) = self.observed.get_mut(&spot.path) else {
            return;
        };
        levels.retain(|level| {
            let is_over = match level.tags == spot.tags {
                true => is_changed,
                false => is_ok,
            };
            // one asked for since is answered later
            !is_over || level.asked > stamp
        });
        for level in levels.iter_mut() {
            match level.tags == spot.tags {
                true if is_ok => level.is_mounted = true,
                true if is_changed => level.is_mounted = false,
                false if is_ok => level.is_mounted = false,
                _ => {}
            }
        }
        if levels.is_empty() {
            self.observed.remove(&spot.path);
        }
    }

    /// The clients that observe the level at `path`, each once: those of the mounted API once the device said which one
    /// that is. Its answer to an observe comes before the first update. `None`: the hub knows of none.
    pub(super) fn observers(&self, path: &[u32]) -> Option<Vec<u32>> {
        let levels = self.observed.get(path)?;
        let is_known = levels.iter().any(|level| level.is_mounted);
        let levels = levels.iter().filter(|level| level.is_mounted || !is_known);
        let mut tunnels: Vec<u32> = levels.flat_map(Level::tunnels).collect();
        tunnels.sort_unstable();
        tunnels.dedup();
        Some(tunnels)
    }
}
