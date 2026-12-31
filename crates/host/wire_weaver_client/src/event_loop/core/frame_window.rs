//! The room requests take at a device behind a medium without flow control (TR-37): a CAN node's receive FIFO holds a
//! few frames, and one that arrives when it is full is lost.

use std::collections::HashMap;

use crate::SeqTy;
use crate::event_loop::transport::FramesOf;

/// The frames of the requests in flight, against [ww_link::DeviceInfo::rx_frames].
#[derive(Default)]
pub(super) struct FrameWindow {
    /// `None` for a medium with flow control: nothing is limited
    frames_of: Option<FramesOf>,
    /// 0: the device didn't say, nothing is limited
    room: usize,
    in_flight: HashMap<SeqTy, usize>,
}

impl FrameWindow {
    pub(super) fn set_frames_of(&mut self, frames_of: Option<FramesOf>) {
        self.frames_of = frames_of;
    }

    pub(super) fn set_room(&mut self, frames: u8) {
        self.room = frames.into();
    }

    /// Whether requests have to wait for room here at all.
    pub(super) fn limits(&self) -> bool {
        self.limiting().is_some()
    }

    fn limiting(&self) -> Option<FramesOf> {
        self.frames_of.filter(|_| self.room > 0)
    }

    /// Whether `request` may go out now. A request longer than the room goes alone: the device takes its frames out
    /// while the rest arrive.
    pub(super) fn fits(&self, request: &[u8]) -> bool {
        let Some(frames_of) = self.limiting() else {
            return true;
        };
        let taken: usize = self.in_flight.values().sum();
        taken == 0 || taken + frames_of(request) <= self.room
    }

    pub(super) fn sent(&mut self, seq: SeqTy, request: &[u8]) {
        if let Some(frames_of) = self.limiting() {
            self.in_flight.insert(seq, frames_of(request));
        }
    }

    /// Another link: what was in flight is not this device's to hold.
    pub(super) fn clear(&mut self) {
        self.in_flight.clear();
    }

    /// The device took the request out of its FIFO.
    pub(super) fn received(&mut self, seq: SeqTy) {
        self.in_flight.remove(&seq);
    }
}
