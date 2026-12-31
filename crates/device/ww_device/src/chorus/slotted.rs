//! A server whose node sends by the schedule of its bus (CBUS-23): the part between the bus's time and the medium.

use core::time::Duration;

use wire_weaver::shrink_wrap::UNib32;
use ww_chorus::GroupId;
use ww_chorus::discovery::Source;
use ww_chorus::time::NodeTime;
use ww_chorus::ww_chorus_api::{NodeId, UidHash};
use ww_link::can::CanNodeId;

use super::{BusReply, Chorus, Time, TimeMedium, TimeTx, Timing, sealed};
use crate::can::hold::ORDINARY_MAX;
use crate::can::schedule::{NoSlotCounts, Ordinary, Schedule, SlotCounting};
use crate::time::Instant;

/// The transmit side of a medium with slots: a CAN sink. Its driver decides whether it can hold frames back.
pub trait SlotTx<K>: TimeTx<K> {
    /// [CanTx::IS_SCHEDULED](crate::can::CanTx::IS_SCHEDULED) of its driver.
    const IS_SCHEDULED: bool;
    /// Whether it sends frames of the CAN FD form.
    const IS_FD: bool;

    /// The node id frames go out from, `None` without one.
    fn slot_source(&mut self) -> Option<CanNodeId>;

    /// The next published value is so old already, see [CanTx::set_age](crate::can::CanTx::set_age).
    fn set_age(&mut self, age: Duration);
}

/// A server's part in the bus's time `T`, and the slots of its node: from `with_schedule`.
///
/// It tells the [Schedule] what the server knows of the node. It keeps the time sync out of the blocks, and publishes
/// the values as ordinary messages while the node can't use its slots.
pub struct Slotted<T, const OWN: usize, K: SlotCounting = NoSlotCounts> {
    time: T,
    schedule: &'static Schedule<OWN, K>,
    /// The node id by discovery, `None` for a node without discovery
    id: Option<Option<NodeId>>,
    /// Of the ranks the slots were found with, `None` before the first time
    ranks: Option<u32>,
    /// When the next round of ordinary messages starts
    due: Instant,
    /// The slot whose value is the next one of the round, `OWN` between two rounds
    next: usize,
}

impl<T, const OWN: usize, K: SlotCounting> sealed::Sealed for Slotted<T, OWN, K> {}

/// A [Chorus] with a part in the bus's time and slots in its schedule.
pub type ChorusSlotted<
    'a,
    F,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    D,
    T,
    const OWN: usize,
    K = NoSlotCounts,
> = Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D, Slotted<T, OWN, K>>;

impl<
    'a,
    F,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    D,
    T: Time,
> Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D, T>
{
    /// Sends by `schedule`, after `with_time`.
    pub(crate) fn with_schedule<const OWN: usize, K: SlotCounting>(
        self,
        schedule: &'static Schedule<OWN, K>,
    ) -> ChorusSlotted<'a, F, GROUPS, SYNCS, BYTES, AT, D, T, OWN, K> {
        const {
            assert!(
                T::SERVES,
                "a schedule needs the time of the bus: `with_time` comes first"
            )
        };
        self.map_time(|time| Slotted {
            time,
            schedule,
            id: None,
            ranks: None,
            due: Instant::from_micros(0),
            next: OWN,
        })
    }
}

impl<
    F,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    D,
    C,
    const OWN: usize,
    K: SlotCounting,
> ChorusSlotted<'_, F, GROUPS, SYNCS, BYTES, AT, D, Timing<'_, C>, OWN, K>
{
    /// The node's part in the bus's time, to set its cable delay or see whom it follows.
    pub fn time(&mut self) -> &mut NodeTime {
        self.time_part().time.node_time()
    }
}

#[cfg(feature = "redundant")]
impl<
    F,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    D,
    C,
    M: embassy_sync::blocking_mutex::raw::RawMutex,
    const BUSES: usize,
    W,
    const OWN: usize,
    K: SlotCounting,
> ChorusSlotted<'_, F, GROUPS, SYNCS, BYTES, AT, D, super::TimingOn<'_, C, M, BUSES, W>, OWN, K>
{
    /// The node's part in the bus's time, to set its cable delay or see whom it follows.
    pub fn time(&mut self) -> &mut NodeTime<BUSES> {
        self.time_part().time.node_time()
    }
}

impl<T: Time, const OWN: usize, K: SlotCounting> Time for Slotted<T, OWN, K> {
    const SERVES: bool = true;

    fn receive(
        &mut self,
        now: Instant,
        from: Source,
        stamp: Option<Instant>,
        message: &[u8],
    ) -> bool {
        self.time.receive(now, from, stamp, message)
    }

    /// At least once in a period: the schedule doesn't wake the server when the node can't use its slots any more.
    fn wake(&self, now: Instant) -> Option<Instant> {
        // the server waits after it sent everything
        self.schedule.ordinary_done();
        let time = self.time.wake(now);
        let time = time.map(|at| self.schedule.sync_from(now, at));
        Some(time.map_or(self.due, |time| time.min(self.due)))
    }

    fn set_members(&mut self, rank_of: impl Fn(GroupId) -> Option<u8>) {
        // FNV-1a over a rank for each group of the table
        let ranks = self.schedule.groups().fold(0x811C_9DC5, |hash: u32, of| {
            let rank = rank_of(of).map_or(u32::from(u8::MAX), u32::from);
            (hash ^ rank).wrapping_mul(0x0100_0193)
        });
        if self.ranks != Some(ranks) {
            self.ranks = Some(ranks);
            self.schedule.set_ranks(rank_of);
            // the slots have other numbers now
            self.next = OWN;
        }
    }

    fn set_id(&mut self, id: Option<NodeId>) {
        self.id = Some(id);
        self.schedule.keep_node(|source| self.is_own(source));
    }
}

impl<K, Tx: SlotTx<K>, T: TimeMedium<K, Tx>, const OWN: usize, N: SlotCounting> TimeMedium<K, Tx>
    for Slotted<T, OWN, N>
{
    fn poll_transmit<'b>(
        &mut self,
        now: Instant,
        uid_hash: Option<UidHash>,
        tx: &mut Tx,
        out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>> {
        self.schedule.ordinary_done();
        // the medium has the old id until discovery sends
        let source = tx.slot_source().filter(|source| self.is_own(*source));
        self.schedule.set_node(source, Tx::IS_FD);
        if self.schedule.sync_from(now, now) == now
            && let Some(sync) = self.time.poll_transmit(now, uid_hash, tx, &mut *out)
        {
            let BusReply {
                to,
                priority,
                message,
                mark,
            } = sync;
            let len = message.len();
            return Some(BusReply {
                to,
                priority,
                message: out.get(..len)?,
                mark,
            });
        }
        // also after a message that was not sent
        tx.set_age(Duration::ZERO);
        let (len, age) = self.ordinary(now, out)?;
        tx.set_age(age);
        Some(BusReply {
            to: Tx::every_node()?,
            priority: ORDINARY_MAX,
            message: out.get(..len)?,
            mark: None,
        })
    }
}

impl<T, const OWN: usize, K: SlotCounting> Slotted<T, OWN, K> {
    /// Whether the node still has the id `source`.
    fn is_own(&self, source: CanNodeId) -> bool {
        let source = NodeId(UNib32(u32::from(source.get())));
        self.id.is_none_or(|id| id == Some(source))
    }

    /// The next value to publish as an ordinary message: the length of the message in `out`, and its age.
    fn ordinary(&mut self, now: Instant, out: &mut [u8]) -> Option<(usize, Duration)> {
        if self.next >= OWN {
            if now < self.due {
                return None;
            }
            let every = Duration::from_micros(u64::from(self.schedule.every().get()));
            self.due = self.due + every;
            if self.due <= now {
                self.due = now + every;
            }
            self.next = 0;
        }
        while self.next < OWN {
            match self.schedule.ordinary(self.next, now, out) {
                Ordinary::Message(len, age) => {
                    self.next += 1;
                    return Some((len, age));
                }
                Ordinary::Nothing => self.next += 1,
                Ordinary::Over => self.next = OWN,
            }
        }
        None
    }
}
