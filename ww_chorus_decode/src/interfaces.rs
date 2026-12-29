//! The interfaces of a capture, with one limit on what their unfinished messages hold together.

use std::collections::BTreeMap;
use std::sync::Arc;

use ww_link::can::{CanId, Instant};

use crate::assembly::{Assembler, Outcome, Sender};
use crate::event::Foreign;

/// The most interfaces followed in one capture. Frames of others are shown as foreign.
pub const INTERFACES_MAX: usize = 64;

/// The most bytes that all messages whose end has not come hold together, 64 MiB, unless
/// [Decoder::with_open_max](crate::Decoder::with_open_max) sets another number.
pub const OPEN_MAX: usize = 64 * 1024 * 1024;

/// A message that won't be finished.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Cut {
    pub(crate) interface: Arc<str>,
    pub(crate) sender: Sender,
    pub(crate) to: u8,
}

/// Puts together the messages of each interface.
pub(crate) struct Interfaces {
    assemblers: BTreeMap<Arc<str>, Assembler>,
    /// The senders of the open messages by the number of the first frame, so the oldest is first.
    open: BTreeMap<u64, (Arc<str>, Sender)>,
    /// What the open messages hold.
    held: usize,
    /// The limit of `held`.
    pub(crate) open_max: usize,
    /// Frames taken.
    frames: u64,
}

impl Default for Interfaces {
    fn default() -> Self {
        Self {
            assemblers: BTreeMap::new(),
            open: BTreeMap::new(),
            held: 0,
            open_max: OPEN_MAX,
            frames: 0,
        }
    }
}

impl Interfaces {
    /// Takes the next frame of `interface`.
    pub(crate) fn push(
        &mut self,
        interface: &Arc<str>,
        id: CanId,
        data: &[u8],
        at: Instant,
    ) -> Result<Vec<Outcome>, Foreign> {
        if !self.assemblers.contains_key(interface) && self.assemblers.len() == INTERFACES_MAX {
            return Err(Foreign::TooManyInterfaces);
        }
        let entry = self.assemblers.entry(Arc::clone(interface));
        // one name for all its messages: each frame may bring a copy of its own
        let interface = Arc::clone(entry.key());
        let assembler = entry.or_default();
        let sender = (id.source, id.priority.level());
        if let Some(before) = assembler.open(sender) {
            self.open.remove(&before.first_frame);
            self.held -= before.held;
        }
        self.frames += 1;
        let outcomes = assembler.push(self.frames, id, data, at);
        if let Some(after) = assembler.open(sender) {
            self.open.insert(after.first_frame, (interface, sender));
            self.held += after.held;
        }
        Ok(outcomes)
    }

    /// Gives up the oldest open messages until the others are within the limit.
    pub(crate) fn enforce_limit(&mut self) -> Vec<Cut> {
        let mut cuts = Vec::new();
        while self.held > self.open_max
            && let Some(cut) = self.give_up_oldest()
        {
            cuts.push(cut);
        }
        cuts
    }

    /// The messages that the end of the capture cut, the oldest first.
    pub(crate) fn finish(&mut self) -> Vec<Cut> {
        std::iter::from_fn(|| self.give_up_oldest()).collect()
    }

    fn give_up_oldest(&mut self) -> Option<Cut> {
        let (_, (interface, sender)) = self.open.pop_first()?;
        let open = self.assemblers.get_mut(&interface)?.evict(sender)?;
        self.held -= open.held;
        Some(Cut {
            interface,
            sender,
            to: open.to,
        })
    }

    /// What the open messages hold, in bytes.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.held
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Frames, Sent};

    const NODE: u8 = 1;
    /// The bytes of a message in the tests.
    const LEN: usize = 60;

    /// The frames of a message from `source`, and its last one.
    fn split(source: u8) -> (Vec<Sent>, Sent) {
        let mut frames = Frames::new(source, false).message(NODE, 0, &[source; LEN]);
        let last = frames.pop().expect("more than one frame");
        (frames, last)
    }

    fn push(interfaces: &mut Interfaces, name: &str, frame: &Sent) -> Vec<Outcome> {
        let outcomes = interfaces.push(
            &Arc::from(name),
            frame.id,
            &frame.data,
            Instant::from_micros(0),
        );
        outcomes.expect("few interfaces")
    }

    fn senders(cuts: &[Cut]) -> Vec<(&str, u8)> {
        cuts.iter()
            .map(|cut| (&*cut.interface, cut.sender.0))
            .collect()
    }

    #[test]
    fn the_oldest_message_goes_first() {
        let mut interfaces = Interfaces::default();
        // the older one is of the interface and the sender that come last by name and address
        let (first, first_end) = split(9);
        let (second, second_end) = split(2);
        for frame in &first {
            assert!(push(&mut interfaces, "can1", frame).is_empty());
        }
        // room for one of them
        interfaces.open_max = interfaces.held();
        assert!(interfaces.enforce_limit().is_empty());
        assert!(push(&mut interfaces, "can0", &second[0]).is_empty());
        let cuts = interfaces.enforce_limit();
        assert_eq!(senders(&cuts), [("can1", 9)]);
        assert_eq!(cuts[0].to, NODE);
        assert!(interfaces.held() < LEN);

        // the rest of the one given up is skipped, the other one comes whole
        assert!(push(&mut interfaces, "can1", &first_end).is_empty());
        for frame in &second[1..] {
            assert!(push(&mut interfaces, "can0", frame).is_empty());
            assert!(interfaces.enforce_limit().is_empty());
        }
        let bytes = vec![2; LEN];
        let whole = Outcome::Message { kind: 0, bytes };
        assert_eq!(push(&mut interfaces, "can0", &second_end), [whole]);
        assert_eq!(interfaces.held(), 0);
        assert!(interfaces.finish().is_empty());
    }

    #[test]
    fn a_message_above_the_limit_goes_itself() {
        let mut interfaces = Interfaces {
            open_max: LEN / 2,
            ..Interfaces::default()
        };
        let (frames, _) = split(9);
        let mut cuts = Vec::new();
        for frame in &frames {
            assert!(push(&mut interfaces, "can0", frame).is_empty());
            cuts.extend(interfaces.enforce_limit());
            assert!(interfaces.held() <= LEN / 2);
        }
        assert_eq!(senders(&cuts), [("can0", 9)]);
    }

    #[test]
    fn the_end_cuts_the_oldest_first() {
        let mut interfaces = Interfaces::default();
        for (name, source) in [("can1", 9), ("can0", 2), ("can1", 3)] {
            push(&mut interfaces, name, &split(source).0[0]);
        }
        let cuts = interfaces.finish();
        assert_eq!(senders(&cuts), [("can1", 9), ("can0", 2), ("can1", 3)]);
        assert_eq!(interfaces.held(), 0);
        assert!(interfaces.finish().is_empty());
    }
}
