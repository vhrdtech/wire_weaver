//! What a board can send to a stream, and when the task does its part, without a link.

extern crate std;

use core::pin::pin;
use core::sync::atomic::{AtomicBool, Ordering};
use core::task::{Context, Waker};
use std::sync::Arc;
use std::task::Wake;
use std::vec::Vec;

use wire_weaver::shrink_wrap::{RefVec, SerializeShrinkWrap, UVlq32, UVlq64};
use ww_client_server::request::{RequestForm, RequestPath};
use ww_client_server::util::{
    ser_stream_data_bytes_event, ser_stream_sideband_event, ser_value_event,
};
use ww_client_server::{Event, EventKind, Request, RequestKind, resource_path};

use super::*;
use crate::client::pool::Pool;
use crate::client::route::run;
use crate::client::{CallError, Peer, Routes};
use crate::{Clock, Instant};

struct NoClock;

impl Clock for NoClock {
    fn now(&self) -> Instant {
        Instant::from_micros(0)
    }

    fn wait_until(&self, _at: Instant) -> impl Future<Output = ()> {
        core::future::pending()
    }
}

type Pool1 = Peer<1, 8, NoClock>;

/// A stream of bytes, with one byte of arguments.
struct Of<D>(PhantomData<fn() -> D>);

impl<D: StreamDelivery> RequestInfo for Of<D> {
    const RESOURCE: &'static str = "Test::bytes";
    const FORM: RequestForm = RequestForm::StreamOpen;
    const PATH: RequestPath<'static> = RequestPath::Absolute(&[]);
    type Args<'i> = u8;
    type Output<'i> = ();
    type Error<'i> = core::convert::Infallible;
    type Detail = core::convert::Infallible;
}

impl<D: StreamDelivery> StreamOf for Of<D> {
    type Item<'i> = TailBytes<'i>;
    type Delivery = D;
}

const SEQ: u32 = 5;
const PATH: [u32; 1] = [2];
/// Later than any interval of a [Receiver], in µs.
const LATER: u64 = 10_000_000;

fn open<'p, D: StreamDelivery, const BYTES: usize>(
    pool: &'p Pool1,
    stream: &'p Stream<Of<D>, BYTES>,
    args: u8,
) -> StreamReader<'p, Of<D>> {
    let path = resource_path(PATH);
    pool.caller()
        .open_stream(stream, path, None, &args)
        .unwrap()
}

/// What `future` gives without waiting.
fn now<T>(future: impl Future<Output = T>) -> Option<T> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => Some(result),
        Poll::Pending => None,
    }
}

/// The next item, `None` while there is nothing.
fn next<D: StreamDelivery>(
    reader: &mut StreamReader<'_, Of<D>>,
) -> Option<Result<Vec<u8>, StreamError>> {
    now(reader.next()).map(|item| item.map(|bytes| bytes.0.to_vec()))
}

/// Sends the closes, then the open that is due.
fn ask(list: &[&dyn Route]) -> run::Asks {
    loop {
        run::advance(list, 0, true, &|_| Ok(()));
        let mut scratch = [0; 64];
        match run::next_open(list, 0, Some(SEQ), 64, &mut scratch) {
            Some((_, Some(asks))) => return asks,
            // a close
            Some((_, None)) => {}
            None => panic!("nothing is opened"),
        }
    }
}

/// The board's answer to an open.
fn opened(session: u32, live_from: u64) -> Vec<u8> {
    let opened = StreamOpened {
        session: UVlq32(session),
        oldest: UVlq64(live_from),
        live_from: UVlq64(live_from),
        resume_from: None,
        capacity: None,
        max_age: None,
        codec: None,
        result: TailBytes(&[]),
    };
    let mut buf = [0; 64];
    opened.to_ww_bytes(&mut buf).unwrap().to_vec()
}

/// Opens the stream on the board, in `session`.
fn answer(list: &[&dyn Route], session: u32, live_from: u64) {
    let asks = ask(list);
    let mut buf = [0; 64];
    let event = ser_value_event(&mut buf, SEQ, &opened(session, live_from)).unwrap();
    run::answered(list, 0, asks.nth, asks.turn, event);
}

/// The board sends an item of a plain stream.
fn send(list: &[&dyn Route], data: &[u8]) {
    let mut buf = [0; 128];
    let event = ser_stream_data_bytes_event(&mut buf, 0, &resource_path(PATH), data).unwrap();
    assert!(run::receive(list, 0, event));
}

/// The board sends an item of `units` at `pos` of a counted or reliable stream.
fn send_at(list: &[&dyn Route], pos: u64, units: u64, data: &[u8]) {
    let path = resource_path(PATH);
    let kind = EventKind::StreamItem {
        path: RefVec::Slice { slice: &path },
        head: StreamHead {
            units,
            ..StreamHead::at(pos)
        },
        data: TailBytes(data),
    };
    let event = Event {
        seq: UVlq32(0),
        result: Ok(kind),
    };
    let mut buf = [0; 128];
    assert!(run::receive(list, 0, event.to_ww_bytes(&mut buf).unwrap()));
}

fn send_sideband(list: &[&dyn Route], sideband: StreamSideband) {
    let mut buf = [0; 64];
    let event = ser_stream_sideband_event(&mut buf, 0, &resource_path(PATH), sideband).unwrap();
    assert!(run::receive(list, 0, event));
}

/// What the loop tells the board at `now`.
fn told(list: &[&dyn Route], now: u64) -> Vec<StreamSideband> {
    let mut told = Vec::new();
    let mut scratch = [0; 64];
    while let Some(message) = run::next(list, now, 64, &mut scratch) {
        let request = Request::from_ww_bytes(message.0.bytes(&scratch)).unwrap();
        let RequestKind::StreamSideband { sideband } = request.kind else {
            panic!("not a sideband message");
        };
        told.push(sideband);
        assert!(told.len() < 10, "it goes on for good: {told:?}");
    }
    told
}

/// The positions that the board is asked to send again from.
fn asked_again(told: &[StreamSideband]) -> Vec<u64> {
    let resends = told.iter().filter_map(|sideband| match sideband {
        StreamSideband::Resend { from, .. } => Some(from.0),
        _ => None,
    });
    resends.collect()
}

/// The last acknowledged position and the window.
fn acknowledged(told: &[StreamSideband]) -> Option<(u64, u32)> {
    told.iter().rev().find_map(|sideband| match sideband {
        StreamSideband::Ack { have, grant, .. } => Some((have.0, grant.get().0)),
        _ => None,
    })
}

fn dropped(units: u32) -> StreamError {
    StreamError::Missed(Missed {
        units: Some(units),
        by: MissedBy::Ring,
    })
}

#[test]
fn a_position_keeps_its_run_and_session() {
    for run in [Run::Live, Run::Backfill] {
        for session in [0, 1, Position::SESSIONS - 1] {
            for (pos, units) in [(0, 0), (1 << 33, 7), (StreamHead::MAX_POS, u32::MAX)] {
                let at = Position {
                    pos,
                    units,
                    run,
                    session,
                };
                assert_eq!(Position::from_bytes(&at.to_bytes()), at);
            }
        }
    }
}

#[test]
fn a_record_keeps_what_is_missing() {
    let gaps = [
        (Some(3), MissedBy::Ring),
        (Some(4), MissedBy::Device),
        (None, MissedBy::Link),
        (Some(5), MissedBy::Store),
    ];
    for chosen in 0..1 << gaps.len() {
        let chosen = (0..gaps.len()).filter(|nth| chosen & (1 << nth) != 0);
        let chosen: Vec<_> = chosen
            .map(|nth| Missed {
                units: gaps[nth].0,
                by: gaps[nth].1,
            })
            .collect();
        let all = chosen.iter().map(|missed| Missing::new(*missed));
        let missing = all.fold(Missing::NONE, Missing::and);

        let mut counts = [0; GAPS_LEN];
        let (bits, len) = missing.write(&mut counts);
        let mut bytes = std::vec![Kind::Item as u8 | bits];
        bytes.extend_from_slice(&counts[..len]);
        bytes.push(9);
        let mut record = Record::read(&bytes).unwrap();
        assert_eq!((record.kind, record.content), (Kind::Item, &[9][..]));
        let told: Vec<_> = core::iter::from_fn(|| record.missing.take_first()).collect();
        assert_eq!(told, chosen);
    }
}

#[test]
fn an_item_that_fits_only_an_empty_ring_comes_after_a_gap() {
    let (pool, stream) = (
        Pool1::with_clock(NoClock),
        Stream::<Of<PlainStream>, 64>::new(),
    );
    let list: [&dyn Route; 1] = [&stream];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = open(&pool, &stream, 0);
    answer(&list, 1, 0);
    assert_eq!(next(&mut reader), None);
    for round in 0..3 {
        send(&list, &[round; 58]);
        send(&list, &[9; 58]);
        send(&list, &[9; 58]);
        assert_eq!(next(&mut reader), Some(Ok(std::vec![round; 58])));
        assert_eq!(next(&mut reader), Some(Err(dropped(2))));
        assert_eq!(next(&mut reader), None);
    }
}

#[test]
fn a_gap_is_told_between_the_items_around_it() {
    let (pool, stream) = (
        Pool1::with_clock(NoClock),
        Stream::<Of<PlainStream>, 64>::new(),
    );
    let list: [&dyn Route; 1] = [&stream];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = open(&pool, &stream, 0);
    answer(&list, 1, 0);
    assert_eq!(next(&mut reader), None);
    // four have room
    for n in 0..6 {
        send(&list, &[n; 10]);
    }
    for n in 0..3 {
        assert_eq!(next(&mut reader), Some(Ok(std::vec![n; 10])));
    }
    send(&list, &[6; 10]);
    assert_eq!(next(&mut reader), Some(Ok(std::vec![3; 10])));
    assert_eq!(next(&mut reader), Some(Err(dropped(2))));
    assert_eq!(next(&mut reader), Some(Ok(std::vec![6; 10])));
    assert_eq!(next(&mut reader), None);
}

#[test]
fn a_gap_behind_the_last_item_is_told_before_the_end() {
    let (pool, stream) = (
        Pool1::with_clock(NoClock),
        Stream::<Of<PlainStream>, 64>::new(),
    );
    let list: [&dyn Route; 1] = [&stream];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = open(&pool, &stream, 0);
    answer(&list, 1, 0);
    assert_eq!(next(&mut reader), None);
    send(&list, &[1; 58]);
    send(&list, &[2; 58]);
    send_sideband(&list, StreamSideband::Close);
    assert_eq!(next(&mut reader), Some(Ok(std::vec![1; 58])));
    assert_eq!(next(&mut reader), Some(Err(dropped(1))));
    let ended = StreamError::Ended(RouteError::Closed);
    assert_eq!(next(&mut reader), Some(Err(ended.clone())));
    assert_eq!(reader.try_next().err(), Some(ended));
}

/// The task opens the stream with other arguments while the board's answer is on its way.
#[test]
fn an_answer_never_reaches_the_reader_of_other_arguments() {
    let (pool, stream) = (
        Pool1::with_clock(NoClock),
        Stream::<Of<PlainStream>, 64>::new(),
    );
    let list: [&dyn Route; 1] = [&stream];
    let _routes = Routes::new(pool.shared(), &list);
    let reader = open(&pool, &stream, 1);
    ask(&list);
    drop(reader);
    let mut reader = open(&pool, &stream, 2);
    assert!(Route::opened(&stream, 0, &opened(1, 0)).is_ok());
    assert!(now(reader.opened()).is_none());
    answer(&list, 1, 0);
    assert_eq!(now(reader.opened()), Some(Ok(())));
}

struct Flag(AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[test]
fn a_refused_item_is_asked_for_when_only_the_answer_was_in_the_ring() {
    let (pool, stream) = (
        Pool1::with_clock(NoClock),
        Stream::<Of<ReliableStream>, 64>::new(),
    );
    let list: [&dyn Route; 1] = [&stream];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = open(&pool, &stream, 0);
    answer(&list, 1, 0);
    // has room only without the answer
    send_at(&list, 0, 1, &[1; 32]);
    assert_eq!(asked_again(&told(&list, 0)), [0u64; 0]);

    let is_woken = Arc::new(Flag(AtomicBool::new(false)));
    let waker = Waker::from(is_woken.clone());
    let loops = &pool.shared().wakers.driver;
    loops.set(&Context::from_waker(&waker));
    assert_eq!(next(&mut reader), None);
    assert!(is_woken.0.load(Ordering::Relaxed));
    assert_eq!(asked_again(&told(&list, 0)), [0]);
    send_at(&list, 0, 1, &[1; 32]);
    assert_eq!(next(&mut reader), Some(Ok(std::vec![1; 32])));
}

/// The items behind a refused one, and a question of the board, don't have it asked for while the ring is full: that
/// brings nothing, and the next time would be a timeout later.
#[test]
fn a_refused_item_is_asked_for_once_the_ring_is_empty() {
    let (pool, stream) = (
        Pool1::with_clock(NoClock),
        Stream::<Of<ReliableStream>, 96>::new(),
    );
    let list: [&dyn Route; 1] = [&stream];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = open(&pool, &stream, 0);
    answer(&list, 1, 0);
    assert_eq!(next(&mut reader), None);
    send_at(&list, 0, 1, &[0; 20]);
    // 61 bytes are left: too few for the second one, enough for the third
    send_at(&list, 1, 1, &[1; 40]);
    send_at(&list, 2, 1, &[2; 2]);
    let question = StreamSideband::Query {
        sent: UVlq64(3),
        backfill: None,
    };
    send_sideband(&list, question);
    assert_eq!(asked_again(&told(&list, 0)), [0u64; 0]);

    assert_eq!(next(&mut reader), Some(Ok(std::vec![0; 20])));
    assert_eq!(asked_again(&told(&list, 0)), [0u64; 0]);
    assert_eq!(next(&mut reader), None);
    assert_eq!(asked_again(&told(&list, 0)), [1]);
    send_at(&list, 1, 1, &[1; 40]);
    assert_eq!(next(&mut reader), Some(Ok(std::vec![1; 40])));
}

/// The item sent again after a loss finds the ring full: it is asked for once more without a timeout between.
#[test]
fn an_item_refused_when_it_comes_again_is_asked_for_at_once() {
    let (pool, stream) = (
        Pool1::with_clock(NoClock),
        Stream::<Of<ReliableStream>, 96>::new(),
    );
    let list: [&dyn Route; 1] = [&stream];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = open(&pool, &stream, 0);
    answer(&list, 1, 0);
    assert_eq!(next(&mut reader), None);
    send_at(&list, 0, 1, &[0; 20]);
    // the one before it was lost on the way
    send_at(&list, 2, 1, &[2; 2]);
    assert_eq!(asked_again(&told(&list, 0)), [1]);
    send_at(&list, 1, 1, &[1; 40]);
    assert_eq!(next(&mut reader), Some(Ok(std::vec![0; 20])));
    assert_eq!(next(&mut reader), None);
    assert_eq!(asked_again(&told(&list, 0)), [1]);
}

#[test]
fn the_window_counts_what_records_add() {
    for ring in [64, 256, 4096] {
        for len in 1..=ring - RECORD_HEAD_LEN - 1 - GAPS_LEN - POSITION_LEN {
            let items = window(ring, len) as usize / len;
            assert!(items >= 1);
            let record = RECORD_HEAD_LEN + 1 + POSITION_LEN + len;
            assert!(items * record + GAPS_LEN <= ring, "{items} of {len} bytes");
        }
    }
    assert_eq!(window(64, 0), 2);

    let (pool, stream) = (
        Pool1::with_clock(NoClock),
        Stream::<Of<ReliableStream>, 256>::new(),
    );
    let list: [&dyn Route; 1] = [&stream];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = open(&pool, &stream, 0);
    answer(&list, 1, 0);
    assert_eq!(next(&mut reader), None);
    let mut sent = 0;
    let mut taken = 0;
    // the board always sends as much as it may, and nothing is refused
    send_at(&list, sent, 1, &[0; 6]);
    sent += 1;
    for _ in 0..20 {
        assert!(matches!(next(&mut reader), Some(Ok(_))));
        taken += 1;
        assert_eq!(next(&mut reader), None);
        let told = told(&list, LATER * taken);
        assert_eq!(asked_again(&told), [0u64; 0]);
        let (have, grant) = acknowledged(&told).unwrap();
        assert_eq!(have, sent);
        assert_eq!(grant, window(256, 6));
        while (sent - have) * 6 < u64::from(grant) {
            send_at(&list, sent, 1, &[0; 6]);
            sent += 1;
        }
        for _ in have + 1..sent {
            assert!(matches!(next(&mut reader), Some(Ok(_))));
        }
    }
}

#[test]
fn a_reliable_item_without_units_is_malformed() {
    let (pool, stream) = (
        Pool1::with_clock(NoClock),
        Stream::<Of<ReliableStream>, 64>::new(),
    );
    let list: [&dyn Route; 1] = [&stream];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = open(&pool, &stream, 0);
    answer(&list, 1, 0);
    send_at(&list, 0, 0, &[]);
    let malformed = RouteError::Refused(CallError::Malformed);
    assert_eq!(next(&mut reader), Some(Err(StreamError::Ended(malformed))));
}

#[test]
fn items_of_the_session_before_acknowledge_nothing() {
    let (pool, stream) = (
        Pool1::with_clock(NoClock),
        Stream::<Of<ReliableStream>, 256>::new(),
    );
    let list: [&dyn Route; 1] = [&stream];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = open(&pool, &stream, 0);
    answer(&list, 1, 0);
    for pos in 0..3 {
        send_at(&list, pos, 1, &[1]);
    }
    // the board restarted
    run::lost(&list);
    answer(&list, 2, 0);
    for pos in 0..3 {
        send_at(&list, pos, 1, &[2]);
    }
    for _ in 0..3 {
        assert_eq!(next(&mut reader), Some(Ok(std::vec![1])));
    }
    let restarted = StreamError::Missed(Missed::UNKNOWN);
    assert_eq!(next(&mut reader), Some(Err(restarted)));
    let have = |told: &[StreamSideband]| acknowledged(told).map(|(have, _)| have);
    assert_eq!(have(&told(&list, LATER)), Some(0));
    for _ in 0..2 {
        assert_eq!(next(&mut reader), Some(Ok(std::vec![2])));
    }
    assert_eq!(have(&told(&list, 2 * LATER)), Some(1));
}
