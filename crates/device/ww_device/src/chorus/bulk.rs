//! A node that takes bulk transfers (CBUS-7), given to a server with `with_bulk`.

use super::{BusMedium, BusNext, BusReply, BusRequests, Chorus, NodeKey, sealed};
use crate::time::Instant;
use crate::timed::Unanswered;
use crate::transport::{Addressed, Destination};
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::UNib32;
use ww_chorus::GroupId;
use ww_chorus::bulk::{BulkReceiver, BulkWriter, ReceiverState, WINDOW_WORDS_DEFAULT, is_bulk};
use ww_chorus::ww_chorus_api::NodeId;
use ww_client_server::ww_si::origins::DeviceMicros;

/// A server's node that knows which groups it is in: a [Chorus]. Sealed.
pub trait Member: sealed::Sealed {
    /// Whether the node is in `group`.
    fn is_in(&mut self, group: GroupId) -> bool;
}

impl<F, const GROUPS: usize, const SYNCS: usize, const BYTES: usize, const AT: usize, D, T> Member
    for Chorus<'_, F, GROUPS, SYNCS, BYTES, AT, D, T>
{
    fn is_in(&mut self, group: GroupId) -> bool {
        self.node().rank(group).is_some()
    }
}

/// A server's node `C`, a [Chorus], that takes bulk transfers too: `receiver` keeps account of the chunks, `W` writes
/// them.
///
/// It takes the messages of transfers to the node, to every node and to the groups the node is in, before the node
/// sees them. Its reports go out at the lowest priority, and none without a node id. A transfer stays when the medium
/// goes down and comes back.
pub struct Bulking<'a, C, W, const WORDS: usize = WINDOW_WORDS_DEFAULT> {
    chorus: C,
    receiver: &'a mut BulkReceiver<WORDS>,
    writer: W,
}

impl<'a, C, W, const WORDS: usize> Bulking<'a, C, W, WORDS> {
    pub(crate) fn new(chorus: C, receiver: &'a mut BulkReceiver<WORDS>, writer: W) -> Self {
        Bulking {
            chorus,
            receiver,
            writer,
        }
    }

    /// The node, its discovery and its part in the bus's time.
    pub fn chorus(&mut self) -> &mut C {
        &mut self.chorus
    }

    /// How far the transfer is.
    pub fn state(&self) -> ReceiverState {
        self.receiver.state()
    }

    /// What writes the chunks, to give it time or take what came.
    pub fn writer(&mut self) -> &mut W {
        &mut self.writer
    }

    /// Forgets the transfer without telling the writer ([BulkReceiver::clear]).
    pub fn clear_transfer(&mut self) {
        self.receiver.clear();
    }
}

impl<C, W, const WORDS: usize> sealed::Sealed for Bulking<'_, C, W, WORDS> {}

impl<K, C, W, const WORDS: usize> BusRequests<K> for Bulking<'_, C, W, WORDS>
where
    K: NodeKey,
    C: BusRequests<K> + Member,
    W: BulkWriter,
{
    const SERVES: bool = C::SERVES;
    type Later<'s> = C::Later<'s>;

    fn split(scratch: &mut [u8], answers: bool) -> (&mut [u8], Self::Later<'_>) {
        C::split(scratch, answers)
    }

    fn answers(&self) -> bool {
        self.chorus.answers()
    }

    fn receive<'b>(
        &mut self,
        now: Instant,
        from: K,
        addressed: Addressed,
        message: &[u8],
        out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>> {
        if !is_bulk(message) {
            return self.chorus.receive(now, from, addressed, message, out);
        }
        let mine = match addressed.to {
            Destination::Device | Destination::All => true,
            Destination::Group(group) => self.chorus.is_in(GroupId(group)),
        };
        // a sender without a node id can't be answered, and its address may be another's tomorrow
        if !mine || !from.is_node() {
            return None;
        }
        let sender = NodeId(UNib32(u32::from(from.node().0)));
        let now = DeviceMicros::from_raw(now.as_micros());
        let writer = &mut self.writer;
        let report = self.receiver.receive(now, sender, message, writer, out)?;
        self.chorus.answers().then_some(BusReply {
            to: from,
            priority: Priority::LOWEST,
            message: report,
            mark: None,
        })
    }

    fn next<'q, 'b>(&'q mut self, out: &'b mut [u8]) -> Option<BusNext<'q, 'b, K>> {
        self.chorus.next(out)
    }

    fn answered<'b>(&mut self, event: &[u8], out: &'b mut [u8]) -> Option<BusReply<'b, K>> {
        self.chorus.answered(event, out)
    }

    fn rearm(&mut self, now: Instant) {
        self.chorus.rearm(now);
    }

    fn wake(&self) -> Option<Instant> {
        self.chorus.wake()
    }

    fn or_changed(&self, other: impl Future<Output = ()>) -> impl Future<Output = ()> {
        self.chorus.or_changed(other)
    }

    fn clear(&mut self) {
        self.chorus.clear();
    }

    fn forget_if(&mut self, gone: &dyn Fn(&[u8]) -> bool) -> Option<Unanswered> {
        self.chorus.forget_if(gone)
    }

    fn dropped<'b>(
        &mut self,
        request: Unanswered,
        event: &[u8],
        out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>> {
        self.chorus.dropped(request, event, out)
    }
}

impl<K, Tx, Rx, C, W, const WORDS: usize> BusMedium<K, Tx, Rx> for Bulking<'_, C, W, WORDS>
where
    C: BusMedium<K, Tx, Rx>,
{
    const SENDS: bool = C::SENDS;

    fn poll_transmit<'b>(
        &mut self,
        now: Instant,
        tx: &mut Tx,
        rx: &mut Rx,
        out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>> {
        self.chorus.poll_transmit(now, tx, rx, out)
    }
}
