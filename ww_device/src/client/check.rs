//! What a board sends to every kind of route, right and wrong, driven by random bytes: the unit tests replay it and
//! the `client-routes` fuzz target runs it.
//!
//! No message may panic the client, whatever a board sends goes out as a request that decodes, and no task is told
//! more than its board sent.

use core::marker::PhantomData;

use wire_weaver::shrink_wrap::option_any_vec::OptionAnyVecIter;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{
    self, DeserializeShrinkWrap, RefVec, SerializeShrinkWrap, UNib32, UVlq32, UVlq64,
};
use ww_client_server::max_len::RequestPath;
use ww_client_server::observe::{Budget, ObserveGranted, ObserveMode};
use ww_client_server::request::{RequestForm, RequestInfo};
use ww_client_server::stream::{StreamCursor, StreamHead, StreamOpened};
use ww_client_server::util::ser_value_event;
use ww_client_server::ww_si::{Bytes, Count, Micros};
use ww_client_server::{
    Event, EventKind, Request, RequestKind, ResourceIndex, StreamSideband, resource_path,
};

use super::observe::{Property, SampleReader, Watch};
use super::pool::Pool;
use super::route::{Round, run};
use super::sink::{CreditSink, PlainSink, SinkFeed, SinkFlow, SinkOf, SinkWriter};
use super::still::{NoClock, Pool1, now};
use super::stream::{
    CountedStream, PlainStream, ReliableStream, StreamDelivery, StreamError, StreamOf, StreamReader,
};
use super::{Observed, Route, Routes, Samples, Sink, SinkFrom, Stream};

/// A stream of bytes, with one byte of arguments.
pub(super) struct Of<D>(PhantomData<fn() -> D>);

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

/// A sink of bytes.
struct Into<F>(PhantomData<fn() -> F>);

impl<F: SinkFlow> SinkOf for Into<F> {
    type Item<'i> = TailBytes<'i>;
    type Flow = F;
    const IS_BYTES: bool = true;
}

type Source = fn(u64, &mut [u8]) -> usize;

const ROUTES: usize = 8;
const SEQ: u32 = 5;
const MESSAGE_LEN_MAX: usize = 128;
/// Bytes of one message in the input.
const PIECE_LEN_MAX: usize = 48;
/// Of an event with a [PIECE_LEN_MAX] of data.
const EVENT_LEN_MAX: usize = 160;
/// What a board says it takes of a sink.
const GRANT: u32 = 64;

/// What a run saw, so that a replay can tell it reached the interesting parts.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// Routes a board opened.
    pub opened: usize,
    /// Messages a board sent to an open route.
    pub received: usize,
    /// Items, values and samples a task took.
    pub taken: usize,
    /// Pieces of a sink that went out.
    pub sent: usize,
    /// Tasks whose route ended.
    pub ended: usize,
}

/// The property is the first one of its level.
fn no_slots(_slots: &mut OptionAnyVecIter<'_>, _until: u32) -> Result<(), shrink_wrap::Error> {
    Ok(())
}

/// One route of each kind.
struct Statics {
    plain: Stream<Of<PlainStream>, 96>,
    counted: Stream<Of<CountedStream>, 96>,
    reliable: Stream<Of<ReliableStream>, 96>,
    observed: Observed<u16>,
    samples: Samples<u16, 96>,
    log: Sink<Into<PlainSink>, 128, 0>,
    image: Sink<Into<CreditSink>, 128, 2>,
    from: SinkFrom<Into<CreditSink>, Source, 40>,
}

/// The tasks: each opens its route again once it ended.
#[derive(Default)]
struct Tasks<'p> {
    plain: Option<StreamReader<'p, Of<PlainStream>>>,
    counted: Option<StreamReader<'p, Of<CountedStream>>>,
    reliable: Option<StreamReader<'p, Of<ReliableStream>>>,
    observed: Option<Watch<'p, u16>>,
    samples: Option<SampleReader<'p, u16>>,
    log: Option<SinkWriter<'p, Into<PlainSink>>>,
    image: Option<SinkWriter<'p, Into<CreditSink>>>,
    from: Option<SinkFeed<'p>>,
}

/// What a task got: something, nothing yet, or the end of its route.
enum Got {
    Something,
    Nothing,
    End,
}

fn read<D: StreamDelivery>(reader: &mut StreamReader<'_, Of<D>>) -> Got {
    match reader.try_next() {
        Ok(Some(item)) => {
            assert!(item.0.len() <= PIECE_LEN_MAX, "longer than what was sent");
            Got::Something
        }
        Err(StreamError::Missed(_) | StreamError::Malformed) => Got::Something,
        Ok(None) => Got::Nothing,
        Err(StreamError::Ended(_)) => Got::End,
    }
}

/// The task has `slot`, unless its route ended: then the next step opens it again.
fn step<T>(slot: &mut Option<T>, seen: &mut Seen, get: impl FnOnce(&mut T) -> Got) {
    match slot.as_mut().map(get) {
        Some(Got::Something) => seen.taken += 1,
        Some(Got::End) => {
            seen.ended += 1;
            *slot = None;
        }
        Some(Got::Nothing) | None => {}
    }
}

impl<'p> Tasks<'p> {
    /// Opens what isn't.
    fn open(&mut self, pool: &'p Pool1, of: &'p Statics) {
        let path = |nth: u32| resource_path([nth]);
        let caller = || pool.caller();
        let free = "no other task has it";
        self.plain.get_or_insert_with(|| {
            caller()
                .open_stream(&of.plain, path(0), None, &0)
                .expect(free)
        });
        self.counted.get_or_insert_with(|| {
            let opened = caller().open_stream(&of.counted, path(1), None, &1);
            opened.expect(free)
        });
        self.reliable.get_or_insert_with(|| {
            let opened = caller().open_stream(&of.reliable, path(2), None, &2);
            opened.expect(free)
        });
        self.observed.get_or_insert_with(|| {
            let mode = ObserveMode::OnChange {
                min: Micros::new(UNib32(0)),
            };
            let property = Property::new(0, no_slots);
            let opened = caller().observe(&of.observed, path(3), None, property, mode);
            opened.expect(free)
        });
        self.samples.get_or_insert_with(|| {
            let property = Property::batched(0, no_slots);
            let every = Micros::new(UNib32(0));
            let opened = caller().sample(&of.samples, path(4), None, property, every, every);
            opened.expect(free)
        });
        self.log
            .get_or_insert_with(|| caller().open_sink(&of.log, path(5), None).expect(free));
        self.image
            .get_or_insert_with(|| caller().open_sink(&of.image, path(6), None).expect(free));
        self.from.get_or_insert_with(|| {
            caller()
                .open_sink_from(&of.from, path(7), None)
                .expect(free)
        });
    }

    /// Each does one thing, without waiting.
    fn step(&mut self, until: u64, seen: &mut Seen) {
        step(&mut self.plain, seen, read);
        step(&mut self.counted, seen, read);
        step(&mut self.reliable, seen, read);
        step(&mut self.observed, seen, |watch| {
            got(now(watch.changed()), watch.is_open())
        });
        step(&mut self.samples, seen, |samples| {
            got(now(samples.next()), samples.is_open())
        });
        step(&mut self.log, seen, |sink| {
            put(now(sink.send(&TailBytes(b"log"))), sink.is_open())
        });
        step(&mut self.image, seen, |sink| {
            put(now(sink.send(&TailBytes(b"an image"))), sink.is_open())
        });
        step(&mut self.from, seen, |feed| {
            put(now(feed.send_until(until)), feed.is_open())
        });
    }

    /// The task of the route `nth` drops it.
    fn drop(&mut self, nth: usize) {
        match nth {
            0 => self.plain = None,
            1 => self.counted = None,
            2 => self.reliable = None,
            3 => self.observed = None,
            4 => self.samples = None,
            5 => self.log = None,
            6 => self.image = None,
            _ => self.from = None,
        }
    }
}

/// An error is the end where the route isn't open anymore, and a gap where it is.
fn got<T, E>(result: Option<Result<T, E>>, is_open: bool) -> Got {
    match result {
        Some(Ok(_)) => Got::Something,
        Some(Err(_)) if is_open => Got::Something,
        Some(Err(_)) => Got::End,
        None => Got::Nothing,
    }
}

/// As [got], for a sink: what it took is no item.
fn put<E>(result: Option<Result<(), E>>, is_open: bool) -> Got {
    match result {
        Some(Err(_)) if !is_open => Got::End,
        _ => Got::Nothing,
    }
}

/// The open a board hasn't answered.
struct Asked {
    asks: run::Asks,
    /// Of a sink or a stream that goes on.
    resume: Option<StreamCursor>,
}

/// The answer of a board that does as it should.
fn answer<'b>(nth: usize, asked: &Asked, piece: &[u8], out: &'b mut [u8]) -> &'b [u8] {
    let at = u64::from(piece.first().copied().unwrap_or(0));
    let mut wr = shrink_wrap::BufWriter::new(out);
    let written = match nth {
        // a stream without positions, and a sink without credit
        0 | 5 => Ok(()),
        3 | 4 => wr.write(&ObserveGranted {
            entries: RefVec::Slice { slice: &[] },
            refused: RefVec::Slice { slice: &[] },
            budget: Budget::new(UNib32(1000)),
        }),
        _ => {
            let is_sink = nth > 5;
            let cursor = asked.resume.unwrap_or(StreamCursor {
                session: UVlq32(7),
                pos: UVlq64(at),
            });
            wr.write(&StreamOpened {
                session: cursor.session,
                oldest: cursor.pos,
                live_from: cursor.pos,
                resume_from: None,
                capacity: is_sink.then_some(Bytes::new(UVlq32(GRANT))),
                max_age: None,
                codec: None,
                result: TailBytes(&[]),
            })
        }
    };
    written.expect("an answer fits");
    wr.finish_and_take().expect("an answer fits")
}

/// A sideband message of a stream or sink.
fn sideband(piece: &[u8]) -> StreamSideband {
    let byte = |at: usize| piece.get(at).copied().unwrap_or(0);
    let pos = u64::from(byte(1)) << (byte(2) % 57);
    let grant = Bytes::new(UVlq32(u32::from(byte(3))));
    match byte(0) % 8 {
        0 => StreamSideband::Close,
        1 => StreamSideband::FrameSync,
        2 => StreamSideband::User(UNib32(pos as u32)),
        3 => StreamSideband::Resend {
            from: UVlq64(pos),
            grant,
        },
        4 => StreamSideband::Query {
            backfill: None,
            sent: UVlq64(pos),
        },
        _ => StreamSideband::Ack {
            backfill: None,
            have: UVlq64(pos),
            grant,
        },
    }
}

/// An event of the route `nth` with `piece` in it.
fn event<'b>(what: u8, nth: usize, piece: &[u8], out: &'b mut [u8]) -> &'b [u8] {
    let path: [ResourceIndex; 1] = resource_path([nth as u32]);
    let path = RefVec::Slice { slice: &path };
    let byte = |at: usize| u64::from(piece.get(at).copied().unwrap_or(0));
    let rest = |at: usize| TailBytes(piece.get(at..).unwrap_or(&[]));
    let kind = match what {
        0 => EventKind::StreamData {
            path,
            data: rest(0),
        },
        1 => EventKind::StreamItem {
            path,
            head: StreamHead {
                units: byte(1) % 8,
                lost: (byte(1) >= 0xC0).then_some(byte(2)),
                ..StreamHead::at(byte(0))
            },
            data: rest(3),
        },
        2 => EventKind::StreamSideband {
            path,
            sideband: sideband(piece),
        },
        _ => EventKind::PropertyUpdate {
            path,
            t: None,
            missed: (byte(0) >= 0xC0).then_some(Count::new(UNib32(byte(0) as u32))),
            sample_times: None,
            data: rest(1),
        },
    };
    let event = Event {
        seq: UVlq32(0),
        result: Ok(kind),
    };
    event.to_ww_bytes(out).expect("an event fits")
}

/// `data` is a row of steps: what to do, to which route, how long the piece is, and the piece.
///
/// # Panics
///
/// When the client breaks one of the rules this checks.
pub fn receive(data: &[u8]) -> Seen {
    let pool = Pool1::with_clock(NoClock);
    let source: Source = |at, out| {
        out.fill(at as u8);
        out.len()
    };
    let of = Statics {
        plain: Stream::new(),
        counted: Stream::new(),
        reliable: Stream::new(),
        observed: Observed::new(),
        samples: Samples::new(),
        log: Sink::new(),
        image: Sink::new(),
        from: SinkFrom::new(source),
    };
    let list: [&dyn Route; ROUTES] = [
        &of.plain,
        &of.counted,
        &of.reliable,
        &of.observed,
        &of.samples,
        &of.log,
        &of.image,
        &of.from,
    ];
    let _routes = Routes::new(pool.shared(), &list);
    let (mut tasks, mut seen) = (Tasks::default(), Seen::default());
    let mut asked: [Option<Asked>; ROUTES] = [const { None }; ROUTES];
    let (mut at, mut until) = (0, 0);
    let mut rest = data;
    while let [what, nth, len, tail @ ..] = rest {
        let nth = usize::from(*nth) % ROUTES;
        let (piece, next) = tail.split_at(tail.len().min(usize::from(*len) % PIECE_LEN_MAX));
        rest = next;
        tasks.open(&pool, &of);
        ask(&list, at, &mut asked);

        let (mut value, mut buf) = ([0; EVENT_LEN_MAX], [0; EVENT_LEN_MAX]);
        match what % 16 {
            // a board that answers, mostly as it should
            answers @ 0..=5 => {
                if let Some(asked) = asked[nth].take() {
                    let run::Asks { nth: of_list, turn } = asked.asks;
                    let value = match answers {
                        0 => piece,
                        _ => answer(nth, &asked, piece, &mut value),
                    };
                    let event = ser_value_event(&mut buf, SEQ, value).expect("an event fits");
                    run::answered(&list, at, of_list, turn, event);
                    seen.opened += usize::from(answers != 0);
                }
            }
            6 => seen.received += usize::from(run::receive(&list, at, piece)),
            7 => {
                run::lost(&list);
                asked = [const { None }; ROUTES];
            }
            8 => {
                if let Some(asked) = asked[nth].take() {
                    run::timed_out(&list, at, asked.asks.nth, asked.asks.turn);
                }
            }
            9 => tasks.drop(nth),
            // at most 4 s
            10 => at += u64::from(*len) << 14,
            what => {
                let event = event(what % 4, nth, piece, &mut buf);
                seen.received += usize::from(run::receive(&list, at, event));
            }
        }
        until += u64::from(*len % 4);
        tasks.step(until, &mut seen);
        seen.sent += tell(&list, at);
    }
    seen
}

/// Sends the opens and closes that are due.
fn ask(list: &[&dyn Route], at: u64, asked: &mut [Option<Asked>; ROUTES]) {
    let mut scratch = [0; MESSAGE_LEN_MAX];
    run::advance(list, at, true, &|_| Ok(()));
    // at most a close and an open of each
    for _ in 0..=2 * ROUTES {
        let sent = run::next_open(list, at, Some(SEQ), MESSAGE_LEN_MAX, &mut scratch);
        let Some((message, asks)) = sent else { return };
        let kind = decoded(&message, &scratch);
        if let Some(asks) = asks {
            let resume = match kind {
                RequestKind::StreamOpen { resume, .. } => resume,
                _ => None,
            };
            let nth = usize::from(asks.nth);
            asked[nth] = Some(Asked { asks, resume });
        }
    }
    panic!("it opens and closes for good");
}

/// Sends what the open routes have to say, and counts it.
fn tell(list: &[&dyn Route], at: u64) -> usize {
    let mut scratch = [0; MESSAGE_LEN_MAX];
    run::advance(list, at, true, &|_| Ok(()));
    let mut round = Round::NEW;
    let mut sent = 0;
    while let Some(message) = run::next(list, &mut round, at, MESSAGE_LEN_MAX, &mut scratch) {
        _ = decoded(&message, &scratch);
        sent += 1;
    }
    sent
}

/// Every message is a request that a board can read.
fn decoded<'a>(message: &'a impl super::route::Outgoing, scratch: &'a [u8]) -> RequestKind<'a> {
    let bytes = message.bytes(scratch);
    assert!(bytes.len() <= MESSAGE_LEN_MAX, "longer than a message");
    let request = Request::from_ww_bytes(bytes).expect("a board can read it");
    request.kind
}

#[cfg(test)]
mod tests {
    use super::*;

    /// xorshift64*: the same inputs on every run.
    fn random(state: &mut u64) -> u8 {
        *state ^= *state >> 12;
        *state ^= *state << 25;
        *state ^= *state >> 27;
        (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8
    }

    #[test]
    fn no_board_breaks_a_route() {
        let mut state = 0x9E37_79B9_7F4A_7C15;
        let mut seen = Seen::default();
        for _ in 0..if cfg!(miri) { 3 } else { 1000 } {
            let mut data = [0; 2048];
            data.fill_with(|| random(&mut state));
            let one = receive(&data);
            seen.opened += one.opened;
            seen.received += one.received;
            seen.taken += one.taken;
            seen.sent += one.sent;
            seen.ended += one.ended;
        }
        let Seen {
            opened,
            received,
            taken,
            sent,
            ended,
        } = seen;
        for (count, what) in [
            (opened, "opened"),
            (received, "received"),
            (taken, "taken"),
            (sent, "sent"),
            (ended, "ended"),
        ] {
            assert!(count > 0, "nothing was {what}: {seen:?}");
        }
    }
}
