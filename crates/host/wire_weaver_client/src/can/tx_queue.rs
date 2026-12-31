//! The messages waiting for the bus, sent by priority (TR-35), and the task that sends their frames.
//!
//! The highest priority goes first, messages of one priority in the order they were written. A message that opens or
//! closes a connection keeps its place among the messages to its destination. After [OVERTAKES_MAX] messages went
//! ahead of the oldest one, that one goes, so no priority starves.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, Semaphore};
use tokio::time::Instant;
use tracing::trace;
use wire_weaver::Priority;
use ww_framer::can::CanHeadBits;
use ww_link::CanForm;
use ww_link::can::{CanTransmitter, PRIORITY_LEVELS, may_overtake};
use ww_tap::Dir;

use super::{CanFrame, CanInterface, Routes, SourceId, Watch, record_frame};

/// Messages waiting at once, of the urgent priorities and of the others each: a full queue of batched ones doesn't
/// hold an urgent one back. More senders wait.
const WAITING_MAX: usize = 64;

/// Messages sent ahead of the oldest one before it goes.
const OVERTAKES_MAX: u8 = 16;

impl Watch {
    /// The interface has the message's last frame.
    pub(super) fn sent(self) {
        if let Some(sent) = self.sent {
            // whoever asked may have gone
            _ = sent.send(Instant::now());
        }
    }
}

/// A message's frames.
pub(super) struct TxMessage {
    /// 7 bits: a node id, a group, [ALLOCATOR](super::ALLOCATOR) or [ALL](super::ALL)
    pub(super) destination: u8,
    pub(super) priority: Priority,
    /// Nothing to its destination passes it, and it passes nothing: it opens or closes a connection
    pub(super) keeps_order: bool,
    pub(super) watch: Watch,
    pub(super) frames: Vec<(CanHeadBits, CanFrame)>,
}

/// Where a message goes and whether it may be sent out of turn.
#[derive(Copy, Clone)]
struct Place {
    destination: u8,
    keeps_order: bool,
}

impl Place {
    /// Of two messages, the later may not go first.
    fn is_ordered_with(self, other: Place) -> bool {
        self.destination == other.destination && (self.keeps_order || other.keeps_order)
    }
}

impl TxMessage {
    fn place(&self) -> Place {
        Place {
            destination: self.destination,
            keeps_order: self.keeps_order,
        }
    }
}

struct Entry {
    /// Its place among all messages written
    number: u64,
    message: TxMessage,
}

/// The waiting messages, without the waiting.
#[derive(Default)]
struct Waiting {
    /// By priority level, each the oldest first
    levels: [VecDeque<Entry>; PRIORITY_LEVELS],
    next_number: u64,
    /// Messages sent ahead of the oldest one
    overtakes: u8,
}

impl Waiting {
    fn push(&mut self, message: TxMessage) {
        let number = self.next_number;
        self.next_number += 1;
        self.levels[usize::from(message.priority.level())].push_back(Entry { number, message });
    }

    /// The level that holds the oldest message.
    fn oldest(&self) -> Option<usize> {
        let first = |level: &usize| self.levels[*level].front().map(|entry| entry.number);
        (0..PRIORITY_LEVELS)
            .filter(|level| !self.levels[*level].is_empty())
            .min_by_key(first)
    }

    /// Whether the first message of a level has to wait for an older one of another level.
    fn is_held(&self, entry: &Entry) -> bool {
        let number = entry.number;
        self.levels
            .iter()
            .flat_map(|level| level.iter().take_while(move |e| e.number < number))
            .any(|older| older.message.place().is_ordered_with(entry.message.place()))
    }

    /// The next message to send.
    fn take(&mut self) -> Option<TxMessage> {
        let oldest = self.oldest()?;
        let first = (0..PRIORITY_LEVELS)
            .rev()
            .find(|&level| {
                let first = self.levels[level].front();
                first.is_some_and(|entry| !self.is_held(entry))
            })
            .unwrap_or(oldest);
        let level = if first == oldest || self.overtakes >= OVERTAKES_MAX {
            self.overtakes = 0;
            oldest
        } else {
            self.overtakes += 1;
            first
        };
        self.levels[level].pop_front().map(|entry| entry.message)
    }

    /// The next message that may go between two frames of a split one: urgent, one frame, in another class on every
    /// receiver.
    fn take_passing(&mut self, priority: Priority, place: Place) -> Option<TxMessage> {
        let level = (0..PRIORITY_LEVELS).rev().find(|&level| {
            self.levels[level].front().is_some_and(|entry| {
                let message = &entry.message;
                message.frames.len() == 1
                    && may_overtake(message.priority, priority)
                    && !message.place().is_ordered_with(place)
                    && !self.is_held(entry)
            })
        })?;
        self.levels[level].pop_front().map(|entry| entry.message)
    }
}

/// The bus stopped sending: its interface failed, or it was closed.
pub(super) struct Stopped;

/// The queue in front of the bus's send task.
pub(super) struct TxQueue {
    /// `None` once the send task is gone
    waiting: Mutex<Option<Waiting>>,
    /// A message was added
    added: Notify,
    batched_room: Semaphore,
    urgent_room: Semaphore,
}

impl TxQueue {
    /// The queue and its reading end, for one [send_frames].
    pub(super) fn new() -> (Arc<TxQueue>, TxQueueReader) {
        let queue = Arc::new(TxQueue {
            waiting: Mutex::new(Some(Waiting::default())),
            added: Notify::new(),
            batched_room: Semaphore::new(WAITING_MAX),
            urgent_room: Semaphore::new(WAITING_MAX),
        });
        (queue.clone(), TxQueueReader(queue))
    }

    fn room(&self, priority: Priority) -> &Semaphore {
        if priority.is_urgent() {
            &self.urgent_room
        } else {
            &self.batched_room
        }
    }

    /// Adds a message once there is room for it. Cancel-safe: a cancelled send added nothing.
    pub(super) async fn send(&self, message: TxMessage) -> Result<(), Stopped> {
        let Ok(room) = self.room(message.priority).acquire().await else {
            return Err(Stopped);
        };
        match self.waiting.lock().expect("not poisoned").as_mut() {
            Some(waiting) => waiting.push(message),
            // it went after the permit was given
            None => return Err(Stopped),
        }
        // given back when the message leaves the queue
        room.forget();
        self.added.notify_one();
        Ok(())
    }

    fn take(&self, take: impl FnOnce(&mut Waiting) -> Option<TxMessage>) -> Option<TxMessage> {
        let mut waiting = self.waiting.lock().expect("not poisoned");
        let message = take(waiting.as_mut()?)?;
        drop(waiting);
        self.room(message.priority).add_permits(1);
        Some(message)
    }
}

/// The reading end of a [TxQueue]. Dropped with the send task: from then on [TxQueue::send] fails, and the messages
/// that wait are gone, which their [SendTicket](super::SendTicket)s tell.
pub(super) struct TxQueueReader(Arc<TxQueue>);

impl TxQueueReader {
    async fn next(&self) -> TxMessage {
        loop {
            // one reader, and a notification without a waiter is kept: no message is missed in between
            if let Some(message) = self.0.take(Waiting::take) {
                return message;
            }
            self.0.added.notified().await;
        }
    }

    fn next_passing(&self, priority: Priority, place: Place) -> Option<TxMessage> {
        self.0.take(|waiting| waiting.take_passing(priority, place))
    }
}

impl Drop for TxQueueReader {
    fn drop(&mut self) {
        self.0.batched_room.close();
        self.0.urgent_room.close();
        // no panic on a poisoned lock: this may run while the send task unwinds
        let left = self.0.waiting.lock().ok().and_then(|mut w| w.take());
        drop(left);
    }
}

/// Sends the messages of the queue until the interface fails, which closes the bus.
pub(super) async fn send_frames<I: CanInterface, F: CanForm>(
    interface: Arc<I>,
    messages: TxQueueReader,
    transmitter: CanTransmitter<F>,
    routes: Arc<Routes>,
) {
    let mut out = Out {
        interface,
        transmitter,
        routes,
    };
    loop {
        let message = messages.next().await;
        // between two messages: the frames of one come from one node
        let own = SourceId::Node(out.routes.own());
        if out.transmitter.source() != own {
            out.transmitter.set_source(own);
        }
        if let Err(Stopped) = out.send(message, &messages).await {
            return;
        }
    }
}

/// The bus's interface and the counts of the host's frames.
struct Out<I, F> {
    interface: Arc<I>,
    transmitter: CanTransmitter<F>,
    routes: Arc<Routes>,
}

impl<I: CanInterface, F: CanForm> Out<I, F> {
    /// Sends the frames of `message`. Between two of them, at most one urgent message passes: the split one goes on
    /// at half the rate at worst.
    async fn send(&mut self, message: TxMessage, queue: &TxQueueReader) -> Result<(), Stopped> {
        let place = message.place();
        let TxMessage {
            destination,
            priority,
            mut watch,
            frames,
            ..
        } = message;
        let mut frames = frames.into_iter();
        while let Some(frame) = frames.next() {
            self.send_frame(destination, priority, frame, &mut watch)
                .await?;
            if frames.as_slice().is_empty() {
                break;
            }
            if let Some(urgent) = queue.next_passing(priority, place) {
                let mut watch = urgent.watch;
                for frame in urgent.frames {
                    self.send_frame(urgent.destination, urgent.priority, frame, &mut watch)
                        .await?;
                }
                watch.sent();
            }
        }
        watch.sent();
        Ok(())
    }

    /// Hands a frame to the interface. One that fails closes the bus, before the message is dropped: its ticket tells
    /// why.
    async fn send_frame(
        &mut self,
        destination: u8,
        priority: Priority,
        (head, mut frame): (CanHeadBits, CanFrame),
        watch: &mut Watch,
    ) -> Result<(), Stopped> {
        // the count is taken as the frame leaves, so counts follow the order on the bus
        let id = self.transmitter.next_id(destination, head, priority);
        frame.id = id.to_raw();
        trace!("tx CAN {:08X}#{:02x?}", frame.id, frame.data());
        if let Some(tap) = &mut watch.tap {
            record_frame(tap, Dir::Tx, &frame);
        }
        let sent = match watch.mark.take() {
            Some(mark) => self.interface.send_marked(&frame, mark).await,
            None => self.interface.send(&frame).await,
        };
        sent.map_err(|e| {
            self.routes.close(format!("send: {e}"));
            Stopped
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(tag: u8, level: u8, destination: u8, frames: usize) -> TxMessage {
        let frame = CanFrame::new(0, true, &[tag]).expect("a classic frame");
        TxMessage {
            destination,
            priority: Priority::saturating(level),
            keeps_order: false,
            watch: Watch::default(),
            frames: vec![(CanHeadBits::default(), frame); frames],
        }
    }

    fn waiting(messages: impl IntoIterator<Item = TxMessage>) -> Waiting {
        let mut waiting = Waiting::default();
        for message in messages {
            waiting.push(message);
        }
        waiting
    }

    fn tag(message: &TxMessage) -> u8 {
        message.frames[0].1.data()[0]
    }

    fn drain(waiting: &mut Waiting) -> Vec<u8> {
        std::iter::from_fn(|| waiting.take())
            .map(|message| tag(&message))
            .collect()
    }

    #[test]
    fn the_highest_priority_goes_first_and_one_priority_keeps_its_order() {
        let levels = [2, 0, 2, 7, 4, 7, 0];
        let mut waiting = waiting((0..).zip(levels).map(|(tag, l)| message(tag, l, 1, 1)));
        assert_eq!(drain(&mut waiting), [3, 5, 4, 0, 2, 1, 6]);
    }

    #[test]
    fn the_oldest_message_waits_for_a_bounded_number_of_others() {
        let mut waiting = waiting([message(100, 0, 1, 1)]);
        let mut sent = Vec::new();
        for next in 0..40 {
            waiting.push(message(next, 7, 1, 1));
            sent.push(tag(&waiting.take().expect("one waits")));
        }
        let at = sent.iter().position(|&tag| tag == 100);
        assert_eq!(at, Some(usize::from(OVERTAKES_MAX)));
    }

    /// Requests of an old session stay before the message that opens the next one, and its requests behind it.
    #[test]
    fn a_message_that_opens_a_connection_keeps_its_place() {
        let opens = TxMessage {
            keeps_order: true,
            ..message(1, 4, 1, 1)
        };
        let mut waiting = waiting([
            message(0, 2, 1, 1),
            opens,
            message(2, 7, 1, 1),
            message(3, 5, 2, 1),
        ]);
        assert_eq!(drain(&mut waiting), [3, 0, 1, 2]);
    }

    #[test]
    fn a_split_message_lets_one_frame_of_another_class_pass() {
        let split = message(9, 2, 1, 5);
        let mut waiting = waiting([
            message(0, 3, 1, 1),
            message(1, 4, 1, 2),
            message(2, 4, 1, 1),
            message(3, 5, 1, 1),
        ]);
        let mut pass = |priority| {
            let passing = waiting.take_passing(Priority::saturating(priority), split.place());
            passing.map(|message| tag(&message))
        };
        assert_eq!(pass(3), None, "5 shares a class with 3 on some nodes");
        assert_eq!(pass(2), Some(3));
        // the one behind the split message of its level keeps its order
        assert_eq!(pass(2), None);
    }

    #[tokio::test(start_paused = true)]
    async fn an_urgent_message_finds_room_in_a_queue_full_of_batched_ones() {
        let (queue, reader) = TxQueue::new();
        for _ in 0..WAITING_MAX {
            assert!(queue.send(message(0, 2, 1, 1)).await.is_ok());
        }
        let more = queue.send(message(1, 2, 1, 1));
        tokio::pin!(more);
        assert!(futures_lite::future::poll_once(&mut more).await.is_none());
        assert!(queue.send(message(2, 4, 1, 1)).await.is_ok());
        assert_eq!(tag(&reader.next().await), 2);
        assert!(futures_lite::future::poll_once(&mut more).await.is_none());
        assert_eq!(tag(&reader.next().await), 0);
        assert!(more.await.is_ok());

        let stuck = queue.send(message(3, 2, 1, 1));
        tokio::pin!(stuck);
        assert!(futures_lite::future::poll_once(&mut stuck).await.is_none());
        drop(reader);
        assert!(stuck.await.is_err(), "the send task is gone");
    }
}
