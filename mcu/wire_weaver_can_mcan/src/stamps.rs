//! The stamps of marked frames: the interrupt reads them from the TX event FIFO, [McanTx](crate::McanTx) takes them.
//!
//! A stamp can't go to another frame than its own. The controller copies the mark out of the frame it sent into the
//! event (RM0444 Rev 5, "Tx Event handling"), and stores none for a frame that was cancelled before it went out. A
//! cancelled frame that got through all the same has a true stamp.

use core::cell::RefCell;

use canzone::{FdCanInstance, TxEventReader};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use heapless::Deque;
use ww_device::can::{TxStamp, instant_of};

use crate::Counter;

/// How many stamps wait to be taken. The bus's time marks a few frames a second and takes the stamps before the next.
const QUEUED: usize = 4;

/// The most elements a TX event FIFO has, 3 on the G0 and up to 32 on the H7.
const EVENTS_MAX: usize = 32;

/// The stamps of one instance.
pub(crate) struct Stamps {
    /// Where the events come from, and the clock to put them on. `None` without timestamps.
    pub(crate) source: Option<(TxEventReader, Counter)>,
    queue: Queue,
    /// The frames in the controller and how long each waited. With it every frame has a marker of the driver.
    #[cfg(feature = "tx-waits")]
    pub(crate) waits: Option<&'static mut crate::TxWaits>,
}

/// One per FDCAN instance (H7 has three). A static because the interrupt handler has nothing else to reach them
/// through: it only knows its instance.
static STAMPS: [Mutex<CriticalSectionRawMutex, RefCell<Stamps>>; 3] = [const {
    Mutex::new(RefCell::new(Stamps {
        source: None,
        queue: Queue::new(),
        #[cfg(feature = "tx-waits")]
        waits: None,
    }))
}; 3];

pub(crate) fn with<R>(instance: FdCanInstance, f: impl FnOnce(&mut Stamps) -> R) -> R {
    STAMPS[instance as usize].lock(|stamps| f(&mut stamps.borrow_mut()))
}

/// Stamps the marked frames of the instance of `reader` from now on. Events of frames sent before are dropped: they may
/// be older than the counter's 65 ms.
pub(crate) fn start(instance: FdCanInstance, mut reader: TxEventReader, counter: Counter) {
    while let Ok(Some(_)) = reader.take() {}
    reader.take_lost();
    with(instance, |stamps| {
        *stamps = Stamps {
            source: Some((reader, counter)),
            queue: Queue::new(),
            #[cfg(feature = "tx-waits")]
            waits: stamps.waits.take(),
        };
    });
}

/// Forgets the stamps and the clock of an earlier [McanCan](crate::McanCan).
pub(crate) fn stop(instance: FdCanInstance) {
    with(instance, |stamps| {
        *stamps = Stamps {
            source: None,
            queue: Queue::new(),
            #[cfg(feature = "tx-waits")]
            waits: None,
        };
    });
}

pub(crate) fn is_running(instance: FdCanInstance) -> bool {
    with(instance, |stamps| stamps.source.is_some())
}

/// In the interrupt: takes every event out of the controller, each in a critical section of its own.
pub(crate) fn read_events(instance: FdCanInstance) {
    for _ in 0..EVENTS_MAX {
        let is_more = with(instance, |stamps| {
            let is_more = stamps.read_one();
            if !is_more {
                stamps.count_lost();
            }
            is_more
        });
        if !is_more {
            break;
        }
    }
}

impl Stamps {
    /// Takes the oldest event. False when there is none.
    fn read_one(&mut self) -> bool {
        let Some((reader, counter)) = &mut self.source else {
            return false;
        };
        match reader.take() {
            Ok(Some(event)) => {
                let (now, counter) = counter();
                let stamp = TxStamp {
                    mark: event.marker,
                    started: instant_of(now, counter, event.timestamp),
                };
                #[cfg(feature = "tx-waits")]
                let Some(stamp) = after_waits(&mut self.waits, stamp) else {
                    return true;
                };
                self.queue.push(stamp);
                true
            }
            Ok(None) => false,
            // the layout has no such element: the event can't be read
            Err(_) => {
                self.queue.lose();
                false
            }
        }
    }

    /// Counts the events that found their FIFO full.
    fn count_lost(&mut self) {
        let Some((reader, _)) = &mut self.source else {
            return;
        };
        let is_event_lost = reader.take_lost();
        // the waits know whether the lost event was one of a marked frame
        #[cfg(feature = "tx-waits")]
        let is_event_lost = match &mut self.waits {
            Some(waits) => {
                let marks_lost = waits.take_marks_lost().get();
                self.queue.lost = self.queue.lost.saturating_add(marks_lost);
                false
            }
            None => is_event_lost,
        };
        if is_event_lost {
            self.queue.lose();
        }
    }
}

/// Counts the wait of the frame whose event this is, and gives its stamp the caller's mark back. `None` for a frame sent
/// without one.
#[cfg(feature = "tx-waits")]
fn after_waits(waits: &mut Option<&'static mut crate::TxWaits>, stamp: TxStamp) -> Option<TxStamp> {
    match waits {
        Some(waits) => waits.started(stamp.mark, stamp.started),
        None => Some(stamp),
    }
}

/// The oldest stamp.
pub(crate) fn take(instance: FdCanInstance) -> Option<TxStamp> {
    with(instance, |stamps| stamps.queue.stamps.pop_front())
}

/// The stamps lost since the last call.
pub(crate) fn take_lost(instance: FdCanInstance) -> u32 {
    with(instance, |stamps| core::mem::take(&mut stamps.queue.lost))
}

/// The newest stamps, oldest first.
struct Queue {
    stamps: Deque<TxStamp, QUEUED>,
    lost: u32,
}

impl Queue {
    const fn new() -> Self {
        Self {
            stamps: Deque::new(),
            lost: 0,
        }
    }

    /// Drops the oldest stamp when nobody took any: the newest is of use to the bus's time.
    fn push(&mut self, stamp: TxStamp) {
        if self.stamps.is_full() {
            self.stamps.pop_front();
            self.lose();
        }
        if self.stamps.push_back(stamp).is_err() {
            self.lose();
        }
    }

    fn lose(&mut self) {
        self.lost = self.lost.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ww_device::Instant;

    fn stamp(mark: u8) -> TxStamp {
        TxStamp {
            mark,
            started: Instant::from_micros(u64::from(mark) * 1000),
        }
    }

    #[test]
    fn a_full_queue_keeps_the_newest_stamps() {
        let mut queue = Queue::new();
        for mark in 0..6 {
            queue.push(stamp(mark));
        }
        assert_eq!(queue.lost, 2);
        for mark in 2..6 {
            assert_eq!(queue.stamps.pop_front(), Some(stamp(mark)));
        }
        assert_eq!(queue.stamps.pop_front(), None);
    }

    /// Instances don't share stamps, and a new driver starts without those of the one before.
    #[test]
    fn stop_forgets_only_its_own_instance() {
        let [one, two] = [FdCanInstance::FdCan1, FdCanInstance::FdCan2];
        with(one, |stamps| stamps.queue.push(stamp(1)));
        with(two, |stamps| stamps.queue.push(stamp(2)));
        stop(one);
        assert_eq!(take(one), None);
        assert_eq!(take(two), Some(stamp(2)));
        assert!(!is_running(one));
    }
}
