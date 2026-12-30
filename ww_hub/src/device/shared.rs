//! What the clients of a device share: one stream on the device for all who opened it, and one observe of a trait level
//! for what all of them observe there.

use std::collections::BTreeMap;

use wire_weaver_client::ww_client_server::observe::{
    Budget, ObserveEntry, ObserveMode, ObserveRequestOwned,
};
use wire_weaver_client::ww_client_server::{Priority, RequestKindOwned, StreamSideband};
use ww_device::ww_link::Kind;

use super::{Purpose, State, WAITING_MAX};
use crate::envelope;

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
}

/// Observed properties of one trait level: what each client asked for.
#[derive(Default)]
pub(super) struct Level {
    /// Per client: settings by resource index, with when they were set (the later setting of a property wins)
    pub(super) entries: BTreeMap<u32, BTreeMap<u32, (u64, ObserveEntry)>>,
    budgets: BTreeMap<u32, Option<Budget>>,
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
    pub(super) fn stream_open(
        &mut self,
        id: u32,
        seq: u32,
        bytes: Vec<u8>,
        path: Vec<u32>,
    ) -> Result<(), ()> {
        let stream = self.streams.entry(path.clone()).or_default();
        let alone = stream.subs.iter().all(|t| *t == id);
        if alone || (stream.opened.is_none() && !stream.opening) {
            // the first, or the only one (a reopen, a resume): the device's own
            if !stream.subs.contains(&id) {
                stream.subs.push(id);
            }
            stream.opening = true;
            let rest = envelope::split_seq(&bytes).map(|(_, r)| r.to_vec());
            return self.forward(
                id,
                seq,
                &rest.unwrap_or_default(),
                Purpose::StreamOpen(path),
            );
        }
        if stream.opening {
            if stream.waiting.iter().filter(|(t, _)| *t == id).count() < WAITING_MAX {
                stream.waiting.push((id, bytes));
            } else {
                self.cut(id);
            }
            return Ok(());
        }
        if !stream.subs.contains(&id) {
            stream.subs.push(id);
        }
        if let (Some(opened), Some(queue)) = (&stream.opened, self.tunnels.get(&id))
            && seq != 0
        {
            queue.push(Kind::Data2, envelope::with_seq(seq, opened));
        }
        Ok(())
    }

    /// The device answered a stream open of `tunnel` (`None`: with an error, or not at all).
    pub(super) fn opened(&mut self, tunnel: u32, path: Vec<u32>, opened: Option<Vec<u8>>) {
        let Some(stream) = self.streams.get_mut(&path) else {
            return;
        };
        stream.opening = false;
        let waiting = std::mem::take(&mut stream.waiting);
        match opened {
            Some(opened) => stream.opened = Some(opened),
            None => {
                stream.subs.retain(|t| *t != tunnel);
                if stream.subs.is_empty() {
                    stream.opened = None;
                }
            }
        }
        if stream.subs.is_empty() && waiting.is_empty() {
            let is_open = stream.opened.is_some();
            self.streams.remove(&path);
            if is_open {
                // its client left before the answer
                self.close_stream(&path);
            }
        }
        // answered from the cache, or the next one opens it
        for (t, bytes) in waiting {
            if self.request(t, bytes).is_err() {
                return;
            }
        }
    }

    /// Closes a stream on the device that nobody reads any more, as its client would have.
    pub(super) fn close_stream(&mut self, path: &[u32]) {
        let sideband = StreamSideband::Close;
        let kind = RequestKindOwned::StreamSideband { sideband };
        if let Some(close) = envelope::request(path, Priority::NORMAL, kind) {
            // only queued here: an event loop that is gone is noticed when it is sent
            _ = self.send_own(close);
        }
    }
}
