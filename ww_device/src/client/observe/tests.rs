//! What a board can send to an observed property, right or wrong, without a link.

extern crate std;

use std::vec::Vec;

use wire_weaver::shrink_wrap::UVlq32;
use wire_weaver::shrink_wrap::option_any_vec::OptionAnyVecWriter;
use ww_client_server::observe::{Budget, ObserveRefused as WireRefused};
use ww_client_server::util::{ser_err_event, ser_value_event};
use ww_client_server::{Error, Event, EventKind, resource_path};

use super::*;
use crate::client::pool::Pool;
use crate::client::route::run;
use crate::client::still::{NoClock, Pool1, now};
use crate::client::{CallError, Routes};

const SEQ: u32 = 5;
/// The level of the property.
const LEVEL: [u32; 1] = [2];
const MODE: ObserveMode = ObserveMode::OnChange {
    min: Micros::new(UNib32(0)),
};
const NO_TIME: Micros<UNib32> = Micros::new(UNib32(0));

/// The property is the first one of its level.
fn no_slots(_slots: &mut OptionAnyVecIter<'_>, _until: u32) -> Result<(), shrink_wrap::Error> {
    Ok(())
}

fn watch<'p>(pool: &'p Pool1, observed: &'p Observed<u16>) -> Watch<'p, u16> {
    let property = Property::new(0, no_slots);
    pool.caller()
        .observe(observed, resource_path(LEVEL), None, property, MODE)
        .unwrap()
}

fn sample<'p, T, const BYTES: usize>(
    pool: &'p Pool1,
    samples: &'p Samples<T, BYTES>,
) -> SampleReader<'p, T>
where
    T: Observable + for<'i> SeriesColumns<'i> + 'static,
{
    let property = Property::batched(0, no_slots);
    let path = resource_path(LEVEL);
    pool.caller()
        .sample(samples, path, None, property, NO_TIME, NO_TIME)
        .unwrap()
}

/// Sends what is due; the board answers an open with `refused`.
fn answer(list: &[&dyn Route], refused: &[WireRefused]) {
    let granted = ObserveGranted {
        entries: RefVec::Slice { slice: &[] },
        refused: RefVec::Slice { slice: refused },
        budget: Budget::new(UNib32(1000)),
    };
    let (mut value, mut event) = ([0; 64], [0; 64]);
    let value = granted.to_ww_bytes(&mut value).unwrap();
    let event = ser_value_event(&mut event, SEQ, value).unwrap();
    answer_with(list, event);
}

/// Sends what is due; the board answers an open with `event`.
fn answer_with(list: &[&dyn Route], event: &[u8]) {
    loop {
        run::advance(list, 0, true, &|_| Ok(()));
        let mut scratch = [0; 64];
        match run::next_open(list, 0, Some(SEQ), 64, &mut scratch) {
            Some((_, Some(asks))) => {
                return run::answered(list, 0, asks.nth, asks.turn, event);
            }
            // a close
            Some((_, None)) => {}
            None => panic!("nothing is opened"),
        }
    }
}

/// An update of the level with these slots.
fn update(missed: Option<u32>, times: Option<&[Second]>, slots: &[u8]) -> Vec<u8> {
    let path = resource_path(LEVEL);
    let kind = EventKind::PropertyUpdate {
        path: RefVec::Slice { slice: &path },
        t: Some(Second::micro(7u32)),
        missed: missed.map(|missed| Count::new(UNib32(missed))),
        sample_times: times.map(Series::new),
        data: TailBytes(slots),
    };
    let event = Event {
        seq: UVlq32(0),
        result: Ok(kind),
    };
    let mut buf = [0; 256];
    event.to_ww_bytes(&mut buf).unwrap().to_vec()
}

/// The slots of an update with `value` in the first one.
fn slot<T: SerializeShrinkWrap>(value: &T) -> Vec<u8> {
    let mut buf = [0; 128];
    let mut wr = OptionAnyVecWriter::new(&mut buf, [0]).unwrap();
    wr.write(0, value).unwrap();
    wr.finish_and_take().unwrap().to_vec()
}

fn times(count: u32) -> Vec<Second> {
    (0..count).map(Second::micro).collect()
}

fn malformed() -> ObserveError {
    ObserveError::Ended(RouteError::Refused(CallError::Malformed))
}

#[test]
fn the_newest_value_wins() {
    let (pool, observed) = (Pool1::with_clock(NoClock), Observed::new());
    let list: [&dyn Route; 1] = [&observed];
    let _routes = Routes::new(pool.shared(), &list);
    let mut watch = watch(&pool, &observed);
    answer(&list, &[]);
    assert!(watch.is_open());
    assert_eq!(watch.latest(), None);
    assert_eq!(now(watch.changed()), None);
    for value in [3u16, 4, 5] {
        assert!(run::receive(&list, 0, &update(None, None, &slot(&value))));
    }
    assert_eq!(now(watch.changed()), Some(Ok(5)));
    assert_eq!(now(watch.changed()), None);
    assert_eq!(watch.latest(), Some(5));
    // an update of the level's other properties
    assert!(run::receive(&list, 0, &update(Some(2), None, &[])));
    assert_eq!(now(watch.changed()), None);
}

#[test]
fn a_truncated_value_ends_the_route() {
    let whole = slot(&0x1234u16);
    for len in 1..whole.len() {
        let (pool, observed) = (Pool1::with_clock(NoClock), Observed::new());
        let list: [&dyn Route; 1] = [&observed];
        let _routes = Routes::new(pool.shared(), &list);
        let mut watch = watch(&pool, &observed);
        answer(&list, &[]);
        run::receive(&list, 0, &update(None, None, &whole[..len]));
        assert_eq!(now(watch.changed()), Some(Err(malformed())), "{len} bytes");
        assert!(!watch.is_open());
    }
}

#[test]
fn a_truncated_update_does_no_harm() {
    let (values, times) = ([1u16, 2, 3], times(3));
    let batch = slot(&Batched::Samples(Series::new(&values)));
    let whole = update(Some(1), Some(&times), &batch);
    for len in 0..whole.len() {
        let (pool, samples) = (Pool1::with_clock(NoClock), Samples::<u16, 128>::new());
        let list: [&dyn Route; 1] = [&samples];
        let _routes = Routes::new(pool.shared(), &list);
        let mut reader = sample(&pool, &samples);
        answer(&list, &[]);
        run::receive(&list, 0, &whole[..len]);
        // at most the three samples and what was missed; then it waits, or says why it ended
        let is_end =
            |read: &Option<Result<_, _>>| matches!(read, None | Some(Err(SampleError::Ended(_))));
        let read = (0..5).map(|_| now(reader.next())).find(is_end);
        assert!(read.is_some(), "{len} bytes gave more than was sent");
    }
}

#[test]
fn samples_come_with_their_times() {
    let (pool, samples) = (Pool1::with_clock(NoClock), Samples::<u16, 128>::new());
    let list: [&dyn Route; 1] = [&samples];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = sample(&pool, &samples);
    answer(&list, &[]);
    let values = [10u16, 11];
    let batch = slot(&Batched::Samples(Series::new(&values)));
    run::receive(&list, 0, &update(Some(3), Some(&times(2)), &batch));
    let one = slot(&Batched::One(12u16));
    run::receive(&list, 0, &update(None, None, &one));

    assert_eq!(now(reader.next()), Some(Err(SampleError::Missed(3))));
    for (value, t) in [(10, 0u32), (11, 1), (12, 7)] {
        let t = Some(Second::micro(t));
        assert_eq!(now(reader.next()), Some(Ok(Sample { value, t })));
    }
    assert_eq!(now(reader.next()), None);
}

#[test]
fn another_number_of_times_than_samples_is_malformed() {
    let values = [10u16, 11];
    let batch = slot(&Batched::Samples(Series::new(&values)));
    for times in [None, Some(times(1)), Some(times(3))] {
        let (pool, samples) = (Pool1::with_clock(NoClock), Samples::<u16, 128>::new());
        let list: [&dyn Route; 1] = [&samples];
        let _routes = Routes::new(pool.shared(), &list);
        let mut reader = sample(&pool, &samples);
        answer(&list, &[]);
        run::receive(&list, 0, &update(None, times.as_deref(), &batch));
        let ended = SampleError::Ended(malformed());
        assert_eq!(now(reader.next()), Some(Err(ended)));
    }
}

#[test]
fn a_full_ring_counts_what_it_drops() {
    const SENT: u16 = 20;
    let (pool, samples) = (Pool1::with_clock(NoClock), Samples::<u16, 32>::new());
    let list: [&dyn Route; 1] = [&samples];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = sample(&pool, &samples);
    answer(&list, &[]);
    let send = |value: u16| {
        let one = slot(&Batched::One(value));
        assert!(run::receive(&list, 0, &update(None, None, &one)));
    };
    (0..SENT).for_each(send);
    let (kept, missed) = take_all(&mut reader);
    assert!((1..SENT).contains(&kept), "{kept} samples fit");
    assert_eq!(missed, u32::from(SENT - kept));
    send(SENT);
    let next = now(reader.next()).unwrap();
    assert_eq!(next.map(|sample| sample.value), Ok(SENT));
}

/// Reads samples that count up from 0: how many there are, and how many are missing behind them.
fn take_all(reader: &mut SampleReader<'_, u16>) -> (u16, u32) {
    let mut kept = 0;
    let mut missed = 0;
    while let Some(read) = now(reader.next()) {
        match read {
            Ok(sample) if missed == 0 => {
                assert_eq!(sample.value, kept);
                kept += 1;
            }
            Err(SampleError::Missed(count)) if missed == 0 => missed = count,
            other => panic!("{other:?} behind {missed} missing ones"),
        }
    }
    (kept, missed)
}

#[test]
fn a_batch_longer_than_the_ring_is_counted_to_its_end() {
    let values: Vec<u16> = (0..30).collect();
    let batch = slot(&Batched::Samples(Series::new(&values)));
    let (pool, samples) = (Pool1::with_clock(NoClock), Samples::<u16, 32>::new());
    let list: [&dyn Route; 1] = [&samples];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = sample(&pool, &samples);
    answer(&list, &[]);
    run::receive(&list, 0, &update(None, Some(&times(30)), &batch));
    let (kept, missed) = take_all(&mut reader);
    assert!((1..30).contains(&kept), "{kept} samples fit");
    assert_eq!(u32::from(kept) + missed, 30);
}

#[test]
fn a_batch_longer_than_any_board_makes_is_malformed() {
    for (len, wanted) in [
        (BATCH_LEN_MAX, Ok(5)),
        (BATCH_LEN_MAX + 1, Err(malformed())),
    ] {
        let (pool, observed) = (Pool1::with_clock(NoClock), Observed::<u16>::new());
        let list: [&dyn Route; 1] = [&observed];
        let _routes = Routes::new(pool.shared(), &list);
        let property = Property::batched(0, no_slots);
        let path = resource_path(LEVEL);
        let opened = pool.caller().observe(&observed, path, None, property, MODE);
        let mut watch = opened.unwrap();
        answer(&list, &[]);
        // a column of one value takes a few bytes, whatever its length
        let values = std::vec![5u16; len];
        let batch = slot(&Batched::Samples(Series::new(&values)));
        run::receive(&list, 0, &update(None, None, &batch));
        assert_eq!(now(watch.changed()), Some(wanted), "{len} samples");
    }
}

#[test]
fn what_is_missing_at_the_end_is_told_before_it() {
    let (pool, samples) = (Pool1::with_clock(NoClock), Samples::<u16, 32>::new());
    let list: [&dyn Route; 1] = [&samples];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = sample(&pool, &samples);
    answer(&list, &[]);
    run::receive(&list, 0, &update(Some(4), None, &[]));
    // no slot of this property, then one that is cut off
    let whole = slot(&Batched::One(0x1234u16));
    run::receive(&list, 0, &update(None, None, &whole[..1]));
    assert_eq!(now(reader.next()), Some(Err(SampleError::Missed(4))));
    let ended = SampleError::Ended(malformed());
    assert_eq!(now(reader.next()), Some(Err(ended)));
}

#[test]
fn a_new_reader_does_not_hear_what_the_one_before_missed() {
    let (pool, samples) = (Pool1::with_clock(NoClock), Samples::<u16, 32>::new());
    let list: [&dyn Route; 1] = [&samples];
    let _routes = Routes::new(pool.shared(), &list);
    let first = sample(&pool, &samples);
    answer(&list, &[]);
    run::receive(&list, 0, &update(Some(4), None, &[]));
    drop(first);
    let mut second = sample(&pool, &samples);
    // on its way when the first one was dropped
    run::receive(&list, 0, &update(Some(5), None, &[]));
    assert_eq!(now(second.next()), None);
    answer(&list, &[]);
    run::receive(&list, 0, &update(None, None, &slot(&Batched::One(1u16))));
    let next = now(second.next()).unwrap();
    assert_eq!(next.map(|sample| sample.value), Ok(1));
}

#[test]
fn a_slow_task_gets_samples_and_every_gap_between_them() {
    let (pool, samples) = (Pool1::with_clock(NoClock), Samples::<u16, 32>::new());
    let list: [&dyn Route; 1] = [&samples];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = sample(&pool, &samples);
    answer(&list, &[]);
    let (mut next, mut taken) = (0, 0);
    for value in 0..200u16 {
        let one = slot(&Batched::One(value));
        run::receive(&list, 0, &update(None, None, &one));
        // one look at the ring for four samples
        if value % 4 != 3 {
            continue;
        }
        match now(reader.next()) {
            Some(Ok(sample)) => {
                assert_eq!(sample.value, next, "a sample without its gap");
                next += 1;
                taken += 1;
            }
            Some(Err(SampleError::Missed(missed))) => next += missed as u16,
            other => panic!("{other:?}"),
        }
    }
    // a gap and a sample in turn
    assert!(taken >= 20, "{taken} samples in 50 looks");
}

#[test]
fn a_sample_that_is_too_long_ends_the_route() {
    let samples = Samples::<[u8; SAMPLE_LEN_MAX], 256>::new();
    let pool = Pool1::with_clock(NoClock);
    let list: [&dyn Route; 1] = [&samples];
    let _routes = Routes::new(pool.shared(), &list);
    let mut reader = sample(&pool, &samples);
    answer(&list, &[]);
    let one = slot(&Batched::One([1u8; SAMPLE_LEN_MAX]));
    run::receive(&list, 0, &update(None, None, &one));
    let end = now(reader.next());
    let Some(Err(SampleError::Ended(ObserveError::Ended(RouteError::Refused(why))))) = end else {
        panic!("{end:?}");
    };
    assert!(matches!(why, CallError::TooLong { .. }), "{why:?}");
}

#[test]
fn a_refusal_ends_the_route_until_it_is_opened_again() {
    let (pool, observed) = (Pool1::with_clock(NoClock), Observed::new());
    let list: [&dyn Route; 1] = [&observed];
    let _routes = Routes::new(pool.shared(), &list);
    let mut first = watch(&pool, &observed);
    let refused = |index| WireRefused {
        index: ResourceIndex::new(UNib32(index)),
        reason: ObserveRefusal::ModeNotSupported,
    };
    answer(&list, &[refused(3), refused(0)]);
    let why = ObserveError::Refused(ObserveRefused::Mode);
    assert_eq!(now(first.changed()), Some(Err(why.clone())));
    assert_eq!(now(first.changed()), Some(Err(why)));
    assert!(!first.is_open());

    drop(first);
    let mut second = watch(&pool, &observed);
    // of another property
    answer(&list, &[refused(3)]);
    assert!(second.is_open());
    run::receive(&list, 0, &update(None, None, &slot(&1u16)));
    assert_eq!(now(second.changed()), Some(Ok(1)));
}

#[test]
fn a_value_for_the_task_before_is_not_given_to_the_next_one() {
    let (pool, observed) = (Pool1::with_clock(NoClock), Observed::new());
    let list: [&dyn Route; 1] = [&observed];
    let _routes = Routes::new(pool.shared(), &list);
    let first = watch(&pool, &observed);
    answer(&list, &[]);
    run::receive(&list, 0, &update(None, None, &slot(&1u16)));
    drop(first);
    let mut second = watch(&pool, &observed);
    assert_eq!(second.latest(), None);
    // on its way when the first one was dropped
    run::receive(&list, 0, &update(None, None, &slot(&2u16)));
    observed.put(2);
    assert_eq!(second.latest(), None);
    assert_eq!(now(second.changed()), None);
    answer(&list, &[]);
    run::receive(&list, 0, &update(None, None, &slot(&3u16)));
    assert_eq!(now(second.changed()), Some(Ok(3)));
}

#[cfg(feature = "client-streams")]
#[test]
fn a_batch_is_as_long_as_a_board_makes_it() {
    assert_eq!(BATCH_LEN_MAX, ww_stream::batch::MAX_BATCH);
}

/// A board without any observable property answers `Observe` itself with an error: the same end as a refused property.
#[test]
fn a_board_that_observes_nothing_refuses_the_property() {
    let (pool, observed) = (Pool1::with_clock(NoClock), Observed::new());
    let list: [&dyn Route; 1] = [&observed];
    let _routes = Routes::new(pool.shared(), &list);
    let mut watch = watch(&pool, &observed);
    let mut event = [0; 64];
    let error = Error::bad_path(err_seq::OBSERVE_PATH);
    let event = ser_err_event(&mut event, SEQ, error).unwrap();
    answer_with(&list, event);
    let why = ObserveError::Refused(ObserveRefused::NotObservable);
    assert_eq!(now(watch.changed()), Some(Err(why)));
    assert!(!watch.is_open());
}
