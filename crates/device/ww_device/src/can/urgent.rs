//! Urgent messages that pass a split message in progress (TR-35).
//!
//! A [Server](crate::Server) writes a message to its end, so what a handler or its event loop sends waits for the
//! frames of a long reply. An [UrgentQueue] takes events from anywhere else, another task or an interrupt, and the
//! [CanSink] sends them between two frames. Each is one frame long.

use core::future::Future;
use core::marker::PhantomData;

use embassy_sync::blocking_mutex::raw::RawMutex;
use embassy_sync::channel::Channel;
use wire_weaver::{BlockingMessageSink, ConnectionId, EventWriter, MessageSink, SerializedEvent};
use ww_framer::can::CanHeadBits;
use ww_link::can::may_overtake;
use ww_link::{CanForm, Kind};

use super::hold::URGENT_MAX;
use super::{CanSink, SourceId};
use crate::Priority;
use crate::fmt::warn;
use crate::transport::TxFramer;

/// An event and the frame it goes out in.
#[derive(Copy, Clone)]
struct UrgentFrame<const BYTES: usize> {
    /// The connection whose request it answers, `None` for every session that is up
    connection: Option<ConnectionId>,
    priority: Priority,
    head: CanHeadBits,
    len: usize,
    bytes: [u8; BYTES],
}

/// Why [UrgentQueue::push] took nothing.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum UrgentError {
    /// The event is longer than a frame.
    TooLong,
    /// As many events wait as the queue holds.
    Full,
}

impl core::fmt::Display for UrgentError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            UrgentError::TooLong => "the event is longer than a CAN frame",
            UrgentError::Full => "the queue of urgent events is full",
        })
    }
}

impl core::error::Error for UrgentError {}

/// Up to `SLOTS` events that go out before what the device is sending, a `static` of the firmware given to the
/// medium's sink with [CanSink::with_urgent]. `M` guards it: `CriticalSectionRawMutex` when an interrupt sends.
///
/// `F` is the bus's form and `BYTES` its frame length, 8 on classic CAN and 64 on CAN FD. A slot takes `BYTES` and at
/// most 20 bytes more, and the sink keeps one event besides.
///
/// Events go out in the order they were pushed, to the sessions that are up then; without a session they are dropped.
/// They have at least [Priority::URGENT], and pass a split message whose priority is low enough
/// ([may_overtake]); one that isn't is sent to its end first. On a bus with a schedule their level is 5 at most
/// ([URGENT_MAX]).
///
/// ```ignore
/// static ALARMS: UrgentQueue<CriticalSectionRawMutex, CanFraming, 4, 8> = UrgentQueue::new();
/// // the server's side
/// let sink = CanSink::new(driver, own).with_urgent::<_, 4, 8, 1>(&ALARMS);
/// // any task or interrupt
/// let mut scratch = [0; 8];
/// alarms_ser().overheat_send_blocking(&zone, &mut ALARMS.writer(&mut scratch))?;
/// ```
pub struct UrgentQueue<M: RawMutex, F, const SLOTS: usize, const BYTES: usize> {
    waiting: Channel<M, UrgentFrame<BYTES>, SLOTS>,
    _form: PhantomData<fn() -> F>,
}

impl<M: RawMutex, F: CanForm, const SLOTS: usize, const BYTES: usize> Default
    for UrgentQueue<M, F, SLOTS, BYTES>
{
    fn default() -> Self {
        Self::new()
    }
}

impl<M: RawMutex, F: CanForm, const SLOTS: usize, const BYTES: usize>
    UrgentQueue<M, F, SLOTS, BYTES>
{
    /// An empty queue.
    pub const fn new() -> Self {
        const { assert!(BYTES == F::FRAME_LEN, "a slot holds one frame of the bus") };
        UrgentQueue {
            waiting: Channel::new(),
            _form: PhantomData,
        }
    }

    /// Where generated code sends events (`<name>_send`, `<name>_send_blocking`). `scratch` holds one of them, a
    /// frame's length is enough.
    pub fn writer<'q>(&'q self, scratch: &'q mut [u8]) -> EventWriter<'q, &'q Self> {
        EventWriter::new(self, scratch)
    }

    /// Queues `event`, without waiting.
    ///
    /// # Errors
    ///
    /// See [UrgentError]; nothing is queued.
    pub fn push(&self, event: SerializedEvent<'_>) -> Result<(), UrgentError> {
        let mut bytes = [0; BYTES];
        let mut framer = TxFramer::<F>::new(&mut bytes);
        if framer.write_full(Kind::Data2 as u8, event.bytes()) != Ok(true) {
            return Err(UrgentError::TooLong);
        }
        let (len, out_of_band) = framer.flush_frame().ok_or(UrgentError::TooLong)?;
        let head = F::id_head(&bytes[..len], out_of_band);
        let frame = UrgentFrame {
            connection: event.connection(),
            priority: event.priority().max(Priority::URGENT),
            head,
            len,
            bytes,
        };
        self.waiting.try_send(frame).or(Err(UrgentError::Full))
    }
}

impl<M: RawMutex, F: CanForm, const SLOTS: usize, const BYTES: usize> MessageSink
    for &UrgentQueue<M, F, SLOTS, BYTES>
{
    async fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
        BlockingMessageSink::send(self, event)
    }
}

impl<M: RawMutex, F: CanForm, const SLOTS: usize, const BYTES: usize> BlockingMessageSink
    for &UrgentQueue<M, F, SLOTS, BYTES>
{
    fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
        self.push(event)
            .map_err(|e| warn!("urgent event not sent: {:?}", e))
    }
}

/// The sink's end of an [UrgentQueue], see [CanSink::with_urgent].
pub struct Urgent<'q, M: RawMutex, F, const SLOTS: usize, const BYTES: usize, const HOSTS: usize> {
    queue: &'q UrgentQueue<M, F, SLOTS, BYTES>,
    /// The sessions that are up, by slot
    hosts: [Option<(ConnectionId, SourceId)>; HOSTS],
    /// The one being sent, kept here and not in the future that sends it
    current: UrgentFrame<BYTES>,
}

impl<M: RawMutex, F, const SLOTS: usize, const BYTES: usize, const HOSTS: usize> super::Sealed
    for Urgent<'_, M, F, SLOTS, BYTES, HOSTS>
{
}

impl<M: RawMutex, F: CanForm, const SLOTS: usize, const BYTES: usize, const HOSTS: usize>
    Urgent<'_, M, F, SLOTS, BYTES, HOSTS>
{
    /// Takes the next event, which goes out at the `level` of its priority.
    #[inline(always)]
    fn take_at(&mut self, passing: Option<Priority>, level: impl Fn(Priority) -> Priority) -> bool {
        // only this end takes events out, so the one looked at is the one taken
        let Ok(next) = self.queue.waiting.try_peek() else {
            return false;
        };
        if passing.is_some_and(|split| !may_overtake(level(next.priority), split)) {
            return false;
        }
        let Ok(next) = self.queue.waiting.try_receive() else {
            return false;
        };
        self.current = UrgentFrame {
            priority: level(next.priority),
            ..next
        };
        true
    }
}

impl<M: RawMutex, F: CanForm, const SLOTS: usize, const BYTES: usize, const HOSTS: usize>
    super::UrgentEvents for Urgent<'_, M, F, SLOTS, BYTES, HOSTS>
{
    const HOSTS: usize = HOSTS;

    fn wait(&self) -> impl Future<Output = ()> {
        self.queue.waiting.ready_to_receive()
    }

    fn take(&mut self, passing: Option<Priority>) -> bool {
        self.take_at(passing, |priority| priority)
    }

    fn take_below_slots(&mut self, passing: Option<Priority>) -> bool {
        self.take_at(passing, |priority| priority.min(URGENT_MAX))
    }

    fn destination(&self, slot: usize) -> Option<u8> {
        let (connection, host) = (*self.hosts.get(slot)?)?;
        let only = self.current.connection;
        only.is_none_or(|only| only == connection)
            .then(|| host.get())
    }

    fn current(&self) -> (CanHeadBits, Priority, &[u8]) {
        let UrgentFrame {
            head,
            priority,
            len,
            bytes,
            ..
        } = &self.current;
        (*head, *priority, &bytes[..*len])
    }

    fn set_session(&mut self, slot: usize, host: Option<(ConnectionId, SourceId)>) {
        if let Some(at) = self.hosts.get_mut(slot) {
            *at = host;
        }
    }
}

impl<D, F: CanForm> CanSink<D, F> {
    /// Sends the events of `queue` before what the server sends, also between two frames of a split message. `HOSTS`
    /// is the number of sessions of the server ([with_sessions](crate::Server::with_sessions)), 1 for one that serves
    /// a host at a time: a session in a later slot gets no urgent events.
    pub fn with_urgent<'q, M, const SLOTS: usize, const BYTES: usize, const HOSTS: usize>(
        self,
        queue: &'q UrgentQueue<M, F, SLOTS, BYTES>,
    ) -> CanSink<D, F, Urgent<'q, M, F, SLOTS, BYTES, HOSTS>>
    where
        M: RawMutex,
    {
        CanSink {
            driver: self.driver,
            transmitter: self.transmitter,
            to: self.to,
            mark: self.mark,
            urgent: Urgent {
                queue,
                hosts: [None; HOSTS],
                current: UrgentFrame {
                    connection: None,
                    priority: Priority::URGENT,
                    head: CanHeadBits::default(),
                    len: 0,
                    bytes: [0; BYTES],
                },
            },
        }
    }
}
