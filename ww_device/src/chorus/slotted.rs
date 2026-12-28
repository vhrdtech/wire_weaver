//! A server whose node sends by the schedule of its bus (CBUS-23): the part between the bus's time and the medium.

use core::time::Duration;

use ww_chorus::GroupId;
use ww_chorus::discovery::Source;
use ww_chorus::time::NodeTime;
use ww_chorus::ww_chorus_api::UidHash;
use ww_link::can::CanNodeId;

use super::{BusReply, Chorus, Time, TimeMedium, TimeTx, Timing, sealed};
use crate::can::hold::ORDINARY_MAX;
use crate::can::schedule::{Ordinary, Schedule};
use crate::time::Instant;

/// The transmit side of a medium with slots: a CAN sink. Its driver decides whether it can hold frames back.
pub trait SlotTx<K>: TimeTx<K> {
    /// [CanTx::IS_SCHEDULED](crate::can::CanTx::IS_SCHEDULED) of its driver.
    const IS_SCHEDULED: bool;
    /// Whether it sends frames of the CAN FD form.
    const IS_FD: bool;

    /// The node id frames go out from, `None` without one.
    fn slot_source(&mut self) -> Option<CanNodeId>;
}

/// A server's part in the bus's time `T`, and the slots of its node: from `with_schedule`.
///
/// It tells the [Schedule] what the server knows of the node. It keeps the time sync out of the blocks, and publishes
/// the values as ordinary messages while the node can't use its slots.
pub struct Slotted<T, const OWN: usize> {
    time: T,
    schedule: &'static Schedule<OWN>,
    /// Of the ranks the slots were found with, `None` before the first time
    ranks: Option<u32>,
    /// When the next round of ordinary messages starts
    due: Instant,
    /// The slot whose value is the next one of the round, `OWN` between two rounds
    next: usize,
}

impl<T, const OWN: usize> sealed::Sealed for Slotted<T, OWN> {}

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
> = Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D, Slotted<T, OWN>>;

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
    pub(crate) fn with_schedule<const OWN: usize>(
        self,
        schedule: &'static Schedule<OWN>,
    ) -> ChorusSlotted<'a, F, GROUPS, SYNCS, BYTES, AT, D, T, OWN> {
        const {
            assert!(
                T::SERVES,
                "a schedule needs the time of the bus: `with_time` comes first"
            )
        };
        self.map_time(|time| Slotted {
            time,
            schedule,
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
> ChorusSlotted<'_, F, GROUPS, SYNCS, BYTES, AT, D, Timing<'_, C>, OWN>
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
> ChorusSlotted<'_, F, GROUPS, SYNCS, BYTES, AT, D, super::TimingOn<'_, C, M, BUSES, W>, OWN>
{
    /// The node's part in the bus's time, to set its cable delay or see whom it follows.
    pub fn time(&mut self) -> &mut NodeTime<BUSES> {
        self.time_part().time.node_time()
    }
}

impl<T: Time, const OWN: usize> Time for Slotted<T, OWN> {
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
        }
    }
}

impl<K, Tx: SlotTx<K>, T: TimeMedium<K, Tx>, const OWN: usize> TimeMedium<K, Tx>
    for Slotted<T, OWN>
{
    fn poll_transmit<'b>(
        &mut self,
        now: Instant,
        uid_hash: Option<UidHash>,
        tx: &mut Tx,
        out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>> {
        self.schedule.set_node(tx.slot_source(), Tx::IS_FD);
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
        let len = self.ordinary(now, out)?;
        Some(BusReply {
            to: Tx::every_node()?,
            priority: ORDINARY_MAX,
            message: out.get(..len)?,
            mark: None,
        })
    }
}

impl<T, const OWN: usize> Slotted<T, OWN> {
    /// The next value to publish as an ordinary message, its length in `out`.
    fn ordinary(&mut self, now: Instant, out: &mut [u8]) -> Option<usize> {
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
            match self.schedule.ordinary(self.next, out) {
                Ordinary::Message(len) => {
                    self.next += 1;
                    return Some(len);
                }
                Ordinary::Nothing => self.next += 1,
                Ordinary::Over => self.next = OWN,
            }
        }
        None
    }
}
