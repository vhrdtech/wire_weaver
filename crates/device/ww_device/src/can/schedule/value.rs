//! The newest value of a property that has a slot.

use core::cell::Cell;
use core::future::poll_fn;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use core::task::Poll;

use critical_section::Mutex;
use embassy_sync::waitqueue::AtomicWaker;
use wire_weaver::shrink_wrap::SerializeShrinkWrap;
use ww_chorus::schedule::{Micros, ScheduledItem, SlotItem};

use crate::fmt::error;
use crate::time::Instant;

/// No task waits before the slot.
const NO_LEAD: u32 = u32::MAX;

mod sealed {
    pub trait Sealed {}
}

/// A [Slot] of any type, for the list in [Schedule::new](super::Schedule::new). Sealed.
pub trait SlotValue: sealed::Sealed + Sync {
    /// Whether it is the property that `item` publishes.
    #[doc(hidden)]
    fn is(&self, item: &ScheduledItem<'_>) -> bool;

    /// Copies the message to the start of `out`. `None` without a value that is `wanted`.
    #[doc(hidden)]
    fn read(&self, wanted: Wanted, out: &mut [u8]) -> Option<Message>;

    /// Whether `message` publishes a value of the property.
    #[doc(hidden)]
    fn is_message(&self, message: &[u8]) -> bool;

    /// How long before the slot [ring](Self::ring) is wanted, `None` when nobody waits.
    #[doc(hidden)]
    fn lead(&self) -> Option<Micros<u32>>;

    /// Wakes the task that waits.
    #[doc(hidden)]
    fn ring(&self);
}

/// Which value [SlotValue::read] copies.
#[doc(hidden)]
#[derive(Copy, Clone)]
pub enum Wanted {
    /// The newest one, however old: `keep` in the schedule
    Any,
    /// Another one than the last, and not too old
    New {
        /// The number of the last one
        sent: u32,
        now: Instant,
        age_max: Micros<u64>,
    },
}

/// What [SlotValue::read] copied.
#[doc(hidden)]
pub struct Message {
    pub(super) len: usize,
    /// Of the value, never 0
    pub(super) number: u32,
    /// How old the value is, 0 for [Wanted::Any]
    pub(super) age: Micros<u64>,
}

/// The message that publishes the newest value.
#[derive(Copy, Clone)]
struct Newest<const LEN: usize> {
    bytes: [u8; LEN],
    len: usize,
    /// Goes up with each value, 0 before the first one
    number: u32,
    set_at: Instant,
}

/// The newest value of a property that has a slot in the schedule, a `static` of the firmware.
///
/// It is made from the const that the generated server has for each such property, so one outside the schedule doesn't
/// compile. `LEN` is the room for the message that publishes it: a few bytes more than the value, 8 by default.
///
/// ```ignore
/// static ANGLE: Slot<Angle> = Slot::new(JointBoard::SLOT_JOINT_ANGLE);
/// // any task or interrupt
/// ANGLE.set(angle, clock.now());
/// // or measured just in time
/// loop {
///     ANGLE.before(Micros::new(300)).await;
///     ANGLE.set(encoder.read(), clock.now());
/// }
/// ```
///
/// Each value goes out once in each slot the node has for the property. A slot without a new value stays empty. The
/// value is taken when the frame is prepared, 300 µs before the slot
/// ([SlotInterrupt::with_lead](super::SlotInterrupt::with_lead)). One that is older than one period then is not sent
/// any more: a sensor that failed looks like one, also when slots were skipped.
///
/// With `keep` in the schedule, the slot repeats the last value on purpose. It has no maximum age then: put the time of
/// the measurement or a state into the value when receivers have to know.
pub struct Slot<T, const LEN: usize = 8> {
    item: SlotItem<T>,
    newest: Mutex<Cell<Newest<LEN>>>,
    /// Raw µs, [NO_LEAD] without one
    lead: AtomicU32,
    is_near: AtomicBool,
    waiting: AtomicWaker,
}

impl<T, const LEN: usize> Slot<T, LEN> {
    /// Without a value yet.
    ///
    /// # Panics
    ///
    /// When the message of a value is longer than `LEN`: at compile time in a `static`.
    pub const fn new(item: SlotItem<T>) -> Self {
        assert!(
            item.message_len() <= LEN,
            "`LEN` is shorter than the message of a value"
        );
        Slot {
            item,
            newest: Mutex::new(Cell::new(Newest {
                bytes: [0; LEN],
                len: 0,
                number: 0,
                set_at: Instant::from_micros(0),
            })),
            lead: AtomicU32::new(NO_LEAD),
            is_near: AtomicBool::new(false),
            waiting: AtomicWaker::new(),
        }
    }

    /// Waits until `lead` before the frame of the node's next slot is prepared, to measure a value for it. A `lead` of
    /// a period or more counts from the slot of a later cycle.
    ///
    /// It wakes once in each cycle, also while the node can't use its slots, and never when the node has no slot for the
    /// property or the interrupt doesn't run. After a change of `lead` the first wait may take a cycle longer. One task
    /// waits. The future can be dropped at any time.
    pub async fn before(&self, lead: Micros<u32>) {
        self.is_near.store(false, Ordering::Relaxed);
        self.lead
            .store(lead.get().min(NO_LEAD - 1), Ordering::Relaxed);
        poll_fn(|cx| {
            self.waiting.register(cx.waker());
            match self.is_near.load(Ordering::Acquire) {
                true => Poll::Ready(()),
                false => Poll::Pending,
            }
        })
        .await;
    }
}

impl<T: SerializeShrinkWrap, const LEN: usize> Slot<T, LEN> {
    /// The value for the next slot, in place of one that was not sent yet. From any task or interrupt.
    ///
    /// Its age counts from `measured`, on the server's [Clock](crate::Clock).
    pub fn set(&self, value: T, measured: Instant) {
        let mut bytes = [0; LEN];
        let len = match self.item.write(&value, &mut bytes) {
            Ok(len) if len == self.item.message_len() => len,
            // the server checked at compile time that values have the length in the table
            other => {
                debug_assert!(false, "a value of another length than its slot");
                error!("a value for a slot is not {:?} bytes long", other.ok());
                return;
            }
        };
        critical_section::with(|cs| {
            let newest = self.newest.borrow(cs);
            let number = newest.get().number.wrapping_add(1).max(1);
            newest.set(Newest {
                bytes,
                len,
                number,
                set_at: measured,
            });
        });
    }
}

impl<T, const LEN: usize> sealed::Sealed for Slot<T, LEN> {}

impl<T, const LEN: usize> SlotValue for Slot<T, LEN> {
    fn is(&self, item: &ScheduledItem<'_>) -> bool {
        self.item.is(item)
    }

    fn read(&self, wanted: Wanted, out: &mut [u8]) -> Option<Message> {
        let newest = critical_section::with(|cs| self.newest.borrow(cs).get());
        if newest.number == 0 {
            return None;
        }
        let age = match wanted {
            Wanted::Any => Micros::new(0),
            Wanted::New { sent, now, age_max } => {
                let age = now.as_micros().saturating_sub(newest.set_at.as_micros());
                if sent == newest.number || age > age_max.get() {
                    return None;
                }
                Micros::new(age)
            }
        };
        let message = newest.bytes.get(..newest.len)?;
        out.get_mut(..newest.len)?.copy_from_slice(message);
        Some(Message {
            len: newest.len,
            number: newest.number,
            age,
        })
    }

    fn is_message(&self, message: &[u8]) -> bool {
        // the head of a message is shorter than the message
        let mut head = [0; LEN];
        let len = self.item.write_head(&mut head).ok();
        let head = len.and_then(|len| head.get(..len));
        head.is_some_and(|head| message.starts_with(head))
    }

    fn lead(&self) -> Option<Micros<u32>> {
        let lead = self.lead.load(Ordering::Relaxed);
        (lead != NO_LEAD).then_some(Micros::new(lead))
    }

    fn ring(&self) {
        self.is_near.store(true, Ordering::Release);
        self.waiting.wake();
    }
}
