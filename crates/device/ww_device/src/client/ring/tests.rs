extern crate std;

use std::collections::VecDeque;
use std::vec;
use std::vec::Vec;

use super::*;

/// A record tells its own number and length.
fn content(n: u8) -> Vec<u8> {
    vec![n; usize::from(n) % 11]
}

#[test]
fn records_come_out_as_they_went_in() {
    let ring = RecordRing::<[u8; 40]>::new();
    let ring: &RecordRing = &ring;
    let (mut writer, mut reader) = (ring.writer().unwrap(), ring.reader().unwrap());
    let mut kept = VecDeque::new();
    let mut full = 0;
    for n in 0..250u8 {
        let record = content(n);
        let (a, b) = record.split_at(record.len() / 2);
        let room = ring.room();
        let pushed = writer.push(0, &[a, b]);
        let has_room = room >= record.len() && (room > 0 || kept.is_empty());
        if pushed == Pushed::Stored {
            assert!(has_room, "{n}: room says {room}");
            kept.push_back(record);
        } else {
            assert_eq!(pushed, Pushed::Full);
            full += 1;
        }
        assert_eq!(ring.len(), kept.len());
        for (nth, record) in kept.iter().enumerate() {
            assert_eq!(reader.record(nth), Some(&record[..]), "{n}, {nth}");
        }
        assert_eq!(reader.record(kept.len()), None);
        // sometimes one is taken, sometimes all of them
        let take = if n % 17 == 0 {
            kept.len()
        } else {
            usize::from(n % 3 != 0)
        };
        for _ in 0..take.min(kept.len()) {
            kept.pop_front();
            reader.pop();
        }
    }
    assert!(full > 10, "the ring was full {full} times");
}

#[test]
fn a_record_of_the_whole_ring_fits_an_empty_one() {
    let ring = RecordRing::<[u8; 16]>::new();
    let ring: &RecordRing = &ring;
    let (mut writer, mut reader) = (ring.writer().unwrap(), ring.reader().unwrap());
    assert_eq!(writer.push(0, &[&[1; 5]]), Pushed::Stored);
    reader.pop();
    assert_eq!(ring.room(), 14);
    assert_eq!(writer.push(0, &[&[2; 15]]), Pushed::TooLong);
    assert_eq!(writer.push(0, &[&[2; 14]]), Pushed::Stored);
    assert_eq!(writer.push(0, &[]), Pushed::Full);
    reader.record_mut(0).unwrap()[0] = 9;
    assert_eq!(reader.record(0).unwrap()[..2], [9, 2]);
}

#[test]
fn a_new_reader_gets_nothing_of_the_one_before() {
    let ring = RecordRing::<[u8; 16]>::new();
    let ring: &RecordRing = &ring;
    let (mut writer, mut reader) = (ring.writer().unwrap(), ring.reader().unwrap());
    let old = ring.epoch();
    assert_eq!(writer.push(old, &[&[1]]), Pushed::Stored);
    let new = reader.restart();
    assert_eq!(reader.record(0), None);
    assert_eq!(writer.push(old, &[&[2]]), Pushed::Stale);
    assert_eq!(writer.push(new, &[&[3]]), Pushed::Stored);
    assert_eq!(reader.record(0), Some(&[3][..]));
}

#[test]
fn a_side_has_one_owner() {
    let ring = RecordRing::<[u8; 16]>::new();
    let ring: &RecordRing = &ring;
    let writer = ring.writer();
    assert!(ring.writer().is_none(), "the writer is lent");
    drop(writer);
    assert!(ring.writer().is_some(), "it was given back");
}

#[test]
fn two_threads() {
    static RING: RecordRing<[u8; 32]> = RecordRing::new();
    const RECORDS: u8 = 200;
    let ring: &RecordRing = &RING;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut writer = ring.writer().unwrap();
            for n in 0..RECORDS {
                while writer.push(0, &[&content(n)]) != Pushed::Stored {
                    std::thread::yield_now();
                }
            }
        });
        let mut reader = ring.reader().unwrap();
        for n in 0..RECORDS {
            while reader.record(0).is_none() {
                std::thread::yield_now();
            }
            assert_eq!(reader.record(0), Some(&content(n)[..]));
            reader.pop();
        }
    });
}
