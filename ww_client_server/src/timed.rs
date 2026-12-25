//! Requests that run at a shared time (API-66): [RequestKind::At], and the device's queue of the ones that wait.
//!
//! The queue belongs to a link, not to the API: `ww_device::Server` holds one next to its buffers, gives it every
//! request first and runs the ones whose time came through the same dispatcher as any other. So an API has nothing to
//! declare for it, an answer goes out on the link its request came from, and what a host queued goes when its link
//! does.
//!
//! A queue is a `static` of const size: [SLOTS_DEFAULT] requests by default, each as long as a slot. It does no IO
//! and knows no clock, the caller says what the shared time is.

use crate::builder::{EventBuilder, EventKindBuilder};
use crate::held::{Held, PutError};
use crate::{Error, ErrorKind, EventKindDiscriminants, Request, RequestKind, err_seq};
use wire_weaver::ConnectionId;
use wire_weaver::shrink_wrap::{
    BufWriter, DeserializeShrinkWrap, Error as ShrinkWrapError, RefBox, UVlq32,
};
use ww_si::{Micros, Millis, origins::UnixMicros};

pub use crate::held::{SharedTime, Waiting};

/// A [RequestKind::At] with this time (the epoch itself) runs when it arrives, also on a server without a queue or
/// shared clock. A queue hands its due requests to the dispatcher in this form.
pub const AT_ONCE: UnixMicros<u64> = UnixMicros::from_raw(0);

/// Slots of an [AtQueue] unless the firmware names another number.
pub const SLOTS_DEFAULT: usize = 4;

/// Bytes of a slot of an [AtQueue] unless the firmware names another number: a request's own (about 14 with a path of
/// three levels), and the data of a small write or call.
pub const BYTES_DEFAULT: usize = 64;

/// The wire discriminant of [RequestKind::At].
pub(crate) const AT_DISCRIMINANT: u32 = 14;

/// Bytes of a [RequestKind::At]'s time on the wire.
const T_LEN: usize = size_of::<u64>();

/// What [AtQueue::take] did with a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    /// Not a timed request, or one for [AT_ONCE]: give it to the dispatcher as it is.
    Run,
    /// In the queue for this long: answer with [ser_queued_event].
    Queued(Waiting, Millis<UVlq32>),
    /// Its time passed already: in the queue without an answer, [AtQueue::pop] hands it out now.
    Due,
    /// Refused, nothing ran: answer with [Refusal::ser_event].
    Refused(Waiting, Refusal),
}

/// Why a timed request didn't run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The device has no locked shared clock, or lost it while the request waited.
    ClockNotLocked,
    /// No slot is free.
    QueueFull,
    /// Longer than a slot.
    TooLong,
    /// Of a kind that can't wait (only calls, reads, writes and commits do), or one that doesn't decode.
    Kind,
}

impl Refusal {
    /// The error event that answers `waiting`, nothing at all when its seq is 0.
    pub fn ser_event<'a>(
        self,
        scratch: &'a mut [u8],
        waiting: &Waiting,
    ) -> Result<&'a [u8], ShrinkWrapError> {
        if waiting.seq == 0 {
            return Ok(&[]);
        }
        let (site, kind) = match self {
            Refusal::ClockNotLocked => (err_seq::AT_CLOCK, ErrorKind::ClockNotLocked),
            Refusal::QueueFull => (err_seq::AT_FULL, ErrorKind::AtQueueFull),
            Refusal::TooLong => (err_seq::AT_TOO_LONG, ErrorKind::OperationNotSupported),
            Refusal::Kind => (err_seq::AT_KIND, ErrorKind::OperationNotSupported),
        };
        crate::util::ser_err_event(scratch, waiting.seq, Error::new(site, kind))
    }
}

/// The [EventKind::Queued](crate::EventKind::Queued) that answers `waiting`, whose request runs in `wait`. Nothing
/// at all when its seq is 0.
pub fn ser_queued_event<'a>(
    scratch: &'a mut [u8],
    waiting: &Waiting,
    wait: Millis<UVlq32>,
) -> Result<&'a [u8], ShrinkWrapError> {
    if waiting.seq == 0 {
        return Ok(&[]);
    }
    let mut wr = BufWriter::new(scratch);
    let event_builder = EventBuilder::new(waiting.seq, &mut wr)?;
    let kind_builder = EventKindBuilder::new(&mut wr)?;
    wr.write(&wait)?;
    kind_builder.finish_with_kind(EventKindDiscriminants::Queued, &mut wr);
    event_builder.finish(true, &mut wr);
    wr.finish_and_take()
}

/// `micros` as [EventKind::Queued](crate::EventKind::Queued) says it.
fn millis_ceil(micros: u64) -> Millis<UVlq32> {
    Millis::new(UVlq32(
        u32::try_from(micros.div_ceil(1000)).unwrap_or(u32::MAX),
    ))
}

/// What [AtQueue::pop] hands out.
#[derive(Debug, PartialEq, Eq)]
pub enum Popped<'q> {
    /// Its time came: a request for the dispatcher, as if it had just arrived with [AT_ONCE] on the connection named.
    Run(ConnectionId, &'q [u8]),
    /// Dropped, for the shared time is gone: answer with [Refusal::ClockNotLocked] on the connection named.
    Dropped(ConnectionId, Waiting),
}

/// The timed requests of one link that wait for their time: `SLOTS` of them, each up to `BYTES` long with its path
/// and data. [new](Self::new) is `const`, so it is set up in place in a `static`.
///
/// They run in the order of their times, two with the same time in the order they came.
pub struct AtQueue<const SLOTS: usize = SLOTS_DEFAULT, const BYTES: usize = BYTES_DEFAULT> {
    /// Whole requests, their time already set to [AT_ONCE].
    held: Held<SLOTS, BYTES>,
}

impl<const SLOTS: usize, const BYTES: usize> Default for AtQueue<SLOTS, BYTES> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const SLOTS: usize, const BYTES: usize> AtQueue<SLOTS, BYTES> {
    /// An empty queue.
    pub const fn new() -> Self {
        AtQueue { held: Held::new() }
    }

    /// Look at a request that arrived on `connection`, and keep it when it is a timed one. `shared` is only asked then.
    pub fn take(
        &mut self,
        request: &[u8],
        connection: ConnectionId,
        shared: impl FnOnce() -> SharedTime,
    ) -> Taken {
        // one that doesn't decode is the dispatcher's to refuse
        let Ok(req) = Request::from_ww_bytes(request) else {
            return Taken::Run;
        };
        let RequestKind::At { t, kind } = &req.kind else {
            return Taken::Run;
        };
        if *t == AT_ONCE {
            return Taken::Run;
        }
        let waiting = Waiting {
            seq: req.seq.0,
            priority: req.priority.into(),
        };
        let SharedTime::Locked(now) = shared() else {
            return Taken::Refused(waiting, Refusal::ClockNotLocked);
        };
        let Some(t_start) = time_start(request, kind) else {
            return Taken::Refused(waiting, Refusal::Kind);
        };
        let bytes = match self.held.put(request, *t, connection, waiting) {
            Ok(bytes) => bytes,
            Err(PutError::Full) => return Taken::Refused(waiting, Refusal::QueueFull),
            Err(PutError::TooLong) => return Taken::Refused(waiting, Refusal::TooLong),
        };
        bytes[t_start..t_start + T_LEN].fill(0);
        if t.raw() <= now.raw() {
            Taken::Due
        } else {
            Taken::Queued(waiting, millis_ceil(t.raw() - now.raw()))
        }
    }

    /// The next request to run or to drop at the shared time `shared`, `None` when there is none yet. Its slot is
    /// free once the borrow ends.
    pub fn pop(&mut self, shared: SharedTime) -> Option<Popped<'_>> {
        let released = self.held.pop(shared)?;
        Some(match released.message {
            Some(request) => Popped::Run(released.connection, request),
            None => Popped::Dropped(released.connection, released.waiting),
        })
    }

    /// How long the owner may sleep before it calls [pop](Self::pop) again, see [Held::sleep].
    pub fn sleep(&self, shared: SharedTime) -> Option<Micros<u64>> {
        self.held.sleep(shared)
    }

    /// No request waits.
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// Forget every request that waits, with no answer: the link they came from is gone.
    pub fn clear(&mut self) {
        self.held.clear();
    }

    /// Forget the requests that came on `connection`, with no answer: its session is gone.
    pub fn forget(&mut self, connection: ConnectionId) {
        self.held.forget(connection);
    }

    /// Take out one request that `gone` names by its bytes, those the dispatcher would get, and say who waits for its
    /// answer: the caller gives it. `None` once none is left.
    pub fn forget_if(&mut self, gone: impl Fn(&[u8]) -> bool) -> Option<(ConnectionId, Waiting)> {
        self.held.forget_where(gone)
    }
}

/// Where the time of the [RequestKind::At] with `kind` starts in `request`: right before `kind`'s bytes. `None` when
/// `kind` can't run later.
fn time_start(request: &[u8], kind: &RefBox<'_, RequestKind<'_>>) -> Option<usize> {
    let RefBox::Buf { buf } = kind else {
        return None;
    };
    let mut rd = *buf;
    if !RequestKind::des_shrink_wrap(&mut rd).ok()?.can_wait() {
        return None;
    }
    let kind_start = buf.cursors_in(request)?.front_bit / 8;
    kind_start.checked_sub(T_LEN)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Event, EventKind, PathKind, resource_path};
    use wire_weaver::Priority;
    use wire_weaver::shrink_wrap::{
        RefVec, SerializeShrinkWrap, UVlq32Backfill, tail_bytes::TailBytes,
    };

    /// The connection the requests of a test come on.
    const C: ConnectionId = ConnectionId(1);

    /// A write of `data` at `t` as a host sends it.
    fn at(seq: u32, t: u64, kind: &RequestKind<'_>) -> Vec<u8> {
        let request = Request {
            seq: UVlq32Backfill(0),
            priority: Priority::URGENT.to_wire(),
            context: None,
            path_kind: PathKind::Absolute {
                path: RefVec::Slice {
                    slice: &resource_path([1, 300]),
                },
            },
            kind: RequestKind::At {
                t: UnixMicros::from_raw(t),
                kind: RefBox::new(kind),
            },
        };
        let mut buf = [0; 128];
        let len = request.to_ww_bytes(&mut buf).unwrap().len();
        Request::set_seq(&mut buf[..len], seq).unwrap().to_vec()
    }

    fn write(data: &[u8]) -> RequestKind<'_> {
        RequestKind::Write {
            data: TailBytes(data),
        }
    }

    fn locked(t: u64) -> SharedTime {
        SharedTime::Locked(UnixMicros::from_raw(t))
    }

    /// The seq and data of the write [AtQueue::pop] hands out, as the dispatcher sees it.
    fn popped(queue: &mut AtQueue, t: u64) -> Option<(u32, Vec<u8>)> {
        let Popped::Run(_, bytes) = queue.pop(locked(t))? else {
            panic!("dropped with a clock");
        };
        let request = Request::from_ww_bytes(bytes).unwrap().at_once().unwrap();
        let PathKind::Absolute { path } = &request.path_kind else {
            panic!("another path");
        };
        assert_eq!(
            path.iter().map(Result::unwrap).collect::<Vec<_>>(),
            resource_path([1, 300])
        );
        let RequestKind::Write { data } = request.kind else {
            panic!("not the write");
        };
        Some((request.seq.0, data.0.to_vec()))
    }

    #[test]
    fn runs_in_the_order_of_time_then_of_arrival() {
        let mut queue = AtQueue::<4, 64>::new();
        for (seq, t) in [(1, 300), (200, 100), (3, 300), (70_000, 200)] {
            let taken = queue.take(&at(seq, t, &write(&[seq as u8])), C, || locked(50));
            let priority = Priority::URGENT;
            assert_eq!(
                taken,
                Taken::Queued(Waiting { seq, priority }, Millis::new(UVlq32(1)))
            );
        }
        let one_more = at(9, 60, &write(&[]));
        assert!(matches!(
            queue.take(&one_more, C, || locked(50)),
            Taken::Refused(Waiting { seq: 9, .. }, Refusal::QueueFull)
        ));
        assert_eq!(queue.sleep(locked(50)), Some(Micros::new(50)));
        assert_eq!(popped(&mut queue, 99), None);
        assert_eq!(popped(&mut queue, 100), Some((200, vec![200])));
        assert_eq!(popped(&mut queue, 100), None);
        assert_eq!(
            popped(&mut queue, 1000),
            Some((70_000, vec![70_000u32 as u8]))
        );
        assert_eq!(popped(&mut queue, 1000), Some((1, vec![1])));
        assert_eq!(popped(&mut queue, 1000), Some((3, vec![3])));
        assert!(queue.is_empty());
        assert_eq!(queue.sleep(locked(50)), None);
    }

    #[test]
    fn forgets_the_requests_of_one_connection() {
        let mut queue = AtQueue::<4, 64>::new();
        let other = ConnectionId(2);
        queue.take(&at(1, 100, &write(&[1])), C, || locked(50));
        queue.take(&at(2, 200, &write(&[2])), other, || locked(50));
        queue.forget(C);
        let Some(Popped::Run(connection, _)) = queue.pop(locked(1000)) else {
            panic!("the other connection's request");
        };
        assert_eq!(connection, other);
        assert!(queue.is_empty());
    }

    #[test]
    fn late_or_at_once() {
        let mut queue = AtQueue::<4, 64>::new();
        let late = at(1, 40, &write(&[7]));
        assert_eq!(queue.take(&late, C, || locked(50)), Taken::Due);
        assert_eq!(popped(&mut queue, 50), Some((1, vec![7])));
        // nobody asks for the clock
        let at_once = at(1, 0, &write(&[7]));
        assert_eq!(queue.take(&at_once, C, || panic!("asked")), Taken::Run);
        assert_eq!(queue.take(&[0xff; 3], C, || panic!("asked")), Taken::Run);
    }

    #[test]
    fn needs_the_shared_clock() {
        let mut queue = AtQueue::<4, 64>::new();
        let request = at(5, 100, &write(&[7]));
        let holdover = SharedTime::Holdover(UnixMicros::from_raw(50));
        for shared in [SharedTime::Free, holdover] {
            assert!(matches!(
                queue.take(&request, C, || shared),
                Taken::Refused(Waiting { seq: 5, .. }, Refusal::ClockNotLocked)
            ));
        }
        // one that waits runs on in holdover, and is dropped when the time is gone
        assert!(matches!(
            queue.take(&request, C, || locked(50)),
            Taken::Queued(..)
        ));
        assert_eq!(queue.sleep(holdover), Some(Micros::new(50)));
        assert_eq!(queue.pop(holdover), None);
        assert_eq!(queue.sleep(SharedTime::Free), Some(Micros::new(0)));
        assert!(matches!(
            queue.pop(SharedTime::Free),
            Some(Popped::Dropped(C, Waiting { seq: 5, .. }))
        ));
        assert_eq!(queue.pop(SharedTime::Free), None);
    }

    #[test]
    fn refuses_what_it_cannot_keep() {
        let mut queue = AtQueue::<4, 64>::new();
        let mut refusal = |request: &[u8]| match queue.take(request, C, || locked(50)) {
            Taken::Refused(_, refusal) => refusal,
            taken => panic!("{taken:?}"),
        };
        assert_eq!(refusal(&at(1, 100, &write(&[0; 64]))), Refusal::TooLong);
        let read = RequestKind::Read;
        let nested = RequestKind::At {
            t: AT_ONCE,
            kind: RefBox::new(&read),
        };
        assert_eq!(refusal(&at(1, 100, &nested)), Refusal::Kind);
        // whoever forwards it keeps account of these by their kind, which a timed request hides
        assert_eq!(
            refusal(&at(1, 100, &RequestKind::Introspect)),
            Refusal::Kind
        );
        assert!(queue.is_empty());
    }

    /// A long sleep ends early enough for a clock 2000 ppm slow, and gets there in a few steps.
    #[test]
    fn a_long_sleep_is_cut_short() {
        let mut queue = AtQueue::<4, 64>::new();
        let t = 3_600_000_000;
        assert!(matches!(
            queue.take(&at(1, t, &write(&[])), C, || locked(0)),
            Taken::Queued(..)
        ));
        let (mut now, mut wakes) = (0, 0);
        while let Some(Micros { .. }) = queue.sleep(locked(now)).filter(|s| *s != Micros::new(0)) {
            let sleep = queue.sleep(locked(now)).unwrap();
            now += sleep.get() + sleep.get() / 512;
            wakes += 1;
        }
        assert_eq!(now, t);
        assert!(wakes < 6, "{wakes}");
    }

    #[test]
    fn a_request_is_taken_out_by_its_bytes() {
        let mut queue = AtQueue::<3, 32>::new();
        for (seq, value) in [(1, 7), (2, 8), (3, 7)] {
            let taken = queue.take(&at(seq, 100, &write(&[value])), C, || locked(0));
            assert!(matches!(taken, Taken::Queued(..)), "{seq}");
        }
        let of_seven = |request: &[u8]| {
            let request = Request::from_ww_bytes(request).unwrap().at_once().unwrap();
            matches!(request.kind, RequestKind::Write { data } if data.0 == [7])
        };
        for seq in [1, 3] {
            let (connection, waiting) = queue.forget_if(of_seven).expect("one is left");
            assert_eq!((connection, waiting.seq), (C, seq));
        }
        assert!(queue.forget_if(of_seven).is_none());
        assert!(!queue.is_empty(), "the other one still waits");
    }

    /// A dispatcher with no queue in front of it doesn't run a timed request early.
    #[test]
    fn at_once_is_the_only_time_a_dispatcher_takes() {
        let kind = |bytes: &[u8]| {
            let request = Request::from_ww_bytes(bytes).unwrap().at_once().unwrap();
            request.kind.make_owned().unwrap()
        };
        use crate::RequestKindOwned as Owned;
        let write = write(&[7]);
        assert!(matches!(kind(&at(1, 0, &write)), Owned::Write { .. }));
        assert!(matches!(
            kind(&at(1, 1, &write)),
            Owned::Unknown(AT_DISCRIMINANT)
        ));
        assert!(matches!(
            kind(&at(1, 0, &RequestKind::Introspect)),
            Owned::Unknown(AT_DISCRIMINANT)
        ));
    }

    #[test]
    fn answers() {
        let mut buf = [0; 32];
        let waiting = |seq| Waiting {
            seq,
            priority: Priority::NORMAL,
        };
        let wait = millis_ceil(150_001);
        let queued = ser_queued_event(&mut buf, &waiting(300), wait).unwrap();
        let event = Event::from_ww_bytes(queued).unwrap();
        assert_eq!(event.seq.0, 300);
        let Ok(EventKind::Queued { wait }) = event.result else {
            panic!("not queued");
        };
        assert_eq!(wait.get(), UVlq32(151));
        assert_eq!(millis_ceil(u64::MAX).get(), UVlq32(u32::MAX));
        let nobody = ser_queued_event(&mut buf, &waiting(0), wait).unwrap();
        assert!(nobody.is_empty());
        for (refusal, site, kind) in [
            (Refusal::ClockNotLocked, 71, ErrorKind::ClockNotLocked),
            (Refusal::QueueFull, 72, ErrorKind::AtQueueFull),
            (Refusal::TooLong, 73, ErrorKind::OperationNotSupported),
            (Refusal::Kind, 74, ErrorKind::OperationNotSupported),
        ] {
            let error = refusal.ser_event(&mut buf, &waiting(300)).unwrap();
            let event = Event::from_ww_bytes(error).unwrap();
            let error = event.result.unwrap_err();
            assert_eq!(error.err_seq.0, site);
            assert_eq!(format!("{:?}", error.kind), format!("{kind:?}"));
            assert!(refusal.ser_event(&mut buf, &waiting(0)).unwrap().is_empty());
        }
    }
}
