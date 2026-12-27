//! Which of the frames that the channels bring are copies, for a reader without the controllers' timestamps.
//!
//! It is the firmware's [CopyMatcher], one for each stream, the frames of one source and priority. A PC learns of a
//! frame when the adapter's driver hands it over, and one adapter may do that much later than another, many frames at
//! once. So a frame is taken to have come at any time within [LATE_MAX], and the matcher is left to go by the counts.
//! It keeps [KNOWN_FRAMES] of the stream: a count is then in it once at most, and a new frame never passes for the one
//! 64 before it.
//!
//! A channel further behind than that is followed by its own order: the frame after its last one is late, too.

use std::collections::HashMap;
use std::time::Duration;

use wire_weaver::lifecycle::Instant;
use ww_link::CanId;
use ww_link::can::redundant::{Arrival, CameAt, CanBusHealth, CopyFrame, CopyMatcher, CopyWindow};

use crate::can::CanFrame;

/// How much later than another channel one may bring a frame.
pub(super) const LATE_MAX: Duration = Duration::from_millis(500);

/// How long the frames of a channel that is more than [KNOWN_FRAMES] behind are dropped, while it catches up. One that
/// was cut and comes back exactly 64 frames later looks the same: it is taken for new after this.
const CATCH_UP_MAX: Duration = Duration::from_millis(100);

/// Frames known of each stream: the most in which a 6-bit count is unique.
const KNOWN_FRAMES: usize = 63;
const COUNT_MASK: u8 = 0x3F;

/// Source and priority level.
type StreamKey = (u8, u8);

/// The first copy of each frame that several channels bring.
pub(super) struct Copies<const N: usize> {
    window: CopyWindow,
    /// At most 128 sources with 8 priorities each
    streams: HashMap<StreamKey, Box<Stream<N>>>,
}

/// Where a channel is in a stream.
#[derive(Copy, Clone, Default)]
struct Place {
    /// The count of its last frame
    count: Option<u8>,
    heard: Option<Instant>,
    /// Frames from its last one to the last one passed on
    behind: u32,
    /// Its frames are dropped until then, see [CATCH_UP_MAX]
    catches_up_until: Option<Instant>,
}

struct Stream<const N: usize> {
    copies: CopyMatcher<N, KNOWN_FRAMES>,
    /// The count of the last frame passed on
    newest: Option<u8>,
    places: [Place; N],
}

/// When a frame that was read at `now` may have come.
fn came_at(now: Instant) -> CameAt {
    let earliest = now
        .as_micros()
        .saturating_sub(u64::try_from(LATE_MAX.as_micros()).expect("less than a second"));
    CameAt {
        earliest: Instant::from_micros(earliest),
        latest: now,
    }
}

/// The stream and count of a frame, `None` for one of another protocol.
fn stream_of(frame: &CanFrame) -> Option<(StreamKey, u8)> {
    if !frame.extended {
        return None;
    }
    let id = CanId::from_raw(frame.id)?;
    Some(((id.source, id.priority.level()), id.count))
}

fn copy_of(frame: &CanFrame, bus: usize) -> CopyFrame<'_> {
    CopyFrame {
        bus,
        id: frame.id,
        extended: frame.extended,
        data: frame.data(),
    }
}

/// Whether `frame` goes before `other`, a frame of the same stream.
pub(super) fn precedes(frame: &CanFrame, other: &CanFrame) -> bool {
    copy_of(frame, 0).precedes(&copy_of(other, 0))
}

impl<const N: usize> Copies<N> {
    pub(super) fn new(window: CopyWindow) -> Self {
        Copies {
            window,
            streams: HashMap::new(),
        }
    }

    /// What `frame` of channel `bus`, read at `now`, is.
    pub(super) fn look(&self, bus: usize, frame: &CanFrame, now: Instant) -> Arrival {
        let Some((key, count)) = stream_of(frame) else {
            return Arrival::First { gap: false };
        };
        match self.streams.get(&key) {
            None => Arrival::First { gap: true },
            Some(stream) if stream.is_catching_up(bus, count, now) => Arrival::Copy,
            Some(stream) => stream.copies.look(&copy_of(frame, bus), came_at(now)),
        }
    }

    /// [Self::look], and takes the frame in: pass it on when it is the [first](Arrival::First).
    pub(super) fn take(&mut self, bus: usize, frame: &CanFrame, now: Instant) -> Arrival {
        let Some((key, count)) = stream_of(frame) else {
            return Arrival::First { gap: false };
        };
        let window = self.window;
        let stream = self
            .streams
            .entry(key)
            .or_insert_with(|| Box::new(Stream::new(window)));
        stream.take(bus, count, &copy_of(frame, bus), now)
    }

    /// What is known of each channel at `now`, all streams together. A channel works when it brought a frame since the
    /// last one that it missed.
    pub(super) fn health(&mut self, now: Instant) -> [CanBusHealth; N] {
        let mut all = [CanBusHealth::default(); N];
        for stream in self.streams.values_mut() {
            stream.copies.expire(came_at(now).earliest);
            for (sum, health) in all.iter_mut().zip(stream.copies.health()) {
                sum.last_frame = sum.last_frame.max(health.last_frame);
                sum.missing = sum.missing.wrapping_add(health.missing);
                sum.differing = sum.differing.wrapping_add(health.differing);
                sum.late = sum.late.wrapping_add(health.late);
            }
        }
        for (bus, sum) in all.iter_mut().enumerate() {
            let misses = |stream: &Stream<N>| {
                let health = stream.copies.health()[bus];
                let last = stream.places.iter().filter_map(|place| place.heard).max();
                health.missing > 0 && !health.works && sum.last_frame < last
            };
            sum.works = sum.last_frame.is_some() && !self.streams.values().any(|s| misses(s));
        }
        all
    }
}

impl<const N: usize> Stream<N> {
    fn new(window: CopyWindow) -> Self {
        Stream {
            copies: CopyMatcher::new(window),
            newest: None,
            places: [Place::default(); N],
        }
    }

    /// Whether the frame with `count` is one that `bus` is late with, and too old for the matcher to know.
    fn is_catching_up(&self, bus: usize, count: u8, now: Instant) -> bool {
        let place = &self.places[bus];
        let follows = place
            .count
            .is_some_and(|last| last.wrapping_add(1) & COUNT_MASK == count);
        let is_recent = place
            .heard
            .is_some_and(|heard| now.saturating_duration_since(heard) <= LATE_MAX);
        let has_time = place.catches_up_until.is_none_or(|until| now < until);
        place.behind >= KNOWN_FRAMES as u32 && follows && is_recent && has_time
    }

    fn take(&mut self, bus: usize, count: u8, copy: &CopyFrame<'_>, now: Instant) -> Arrival {
        let is_catching_up = self.is_catching_up(bus, count, now);
        let place = &mut self.places[bus];
        place.count = Some(count);
        place.heard = Some(now);
        if is_catching_up {
            place.behind -= 1;
            place.catches_up_until.get_or_insert(now + CATCH_UP_MAX);
            return Arrival::Copy;
        }
        place.catches_up_until = None;
        let arrival = self.copies.take(copy, came_at(now));
        let from = |last: u8| u32::from(count.wrapping_sub(last) & COUNT_MASK);
        if let Arrival::First { .. } = arrival {
            let passed = self.newest.map_or(1, from).max(1);
            for place in &mut self.places {
                place.behind = place.behind.saturating_add(passed);
            }
            self.places[bus].behind = 0;
            self.newest = Some(count);
        } else if let Some(newest) = self.newest {
            self.places[bus].behind = u32::from(newest.wrapping_sub(count) & COUNT_MASK);
        }
        arrival
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use wire_weaver::Priority;
    use ww_framer::can::CanHeadBits;
    use ww_framer::traits::MessageKind;

    use super::*;

    fn frame(number: u32) -> CanFrame {
        let id = CanId {
            priority: Priority::NORMAL,
            head: CanHeadBits {
                kind: MessageKind::Full,
                channel: 0,
            },
            packed: false,
            destination: 63,
            source: 1,
            count: (number % 64) as u8,
        };
        CanFrame::new(id.to_raw(), true, &number.to_le_bytes()).unwrap()
    }

    fn at(ms: u64) -> Instant {
        Instant::from_millis(1000 + ms)
    }

    fn copies<const N: usize>() -> Copies<N> {
        Copies::new(CopyWindow::classic(NonZeroU32::new(1_000_000).unwrap()))
    }

    fn is_first<const N: usize>(copies: &mut Copies<N>, bus: usize, number: u32, ms: u64) -> bool {
        let looked = copies.look(bus, &frame(number), at(ms));
        let taken = copies.take(bus, &frame(number), at(ms));
        assert_eq!(looked, taken, "frame {number} of bus {bus}");
        matches!(taken, Arrival::First { .. })
    }

    #[test]
    fn a_burst_of_any_length_is_dropped() {
        for burst in [1, 30, 62, 63, 64, 65, 100, 128, 200, 1000] {
            let mut copies = copies::<2>();
            for number in 0..10 {
                assert!(is_first(&mut copies, 0, number, 0));
                assert!(!is_first(&mut copies, 1, number, 0));
            }
            for number in 10..10 + burst {
                assert!(is_first(&mut copies, 0, number, 1 + u64::from(number) / 8));
            }
            let end = 1 + u64::from(10 + burst) / 8;
            for number in 10..10 + burst {
                let first = is_first(&mut copies, 1, number, end);
                assert!(!first, "frame {number}, {burst} frames late");
            }
            // both go on, in turn ahead of each other
            for number in 10 + burst..300 + burst {
                let ahead = number as usize % 2;
                assert!(is_first(&mut copies, ahead, number, end + 1));
                assert!(!is_first(&mut copies, 1 - ahead, number, end + 1));
            }
        }
    }

    #[test]
    fn a_few_frames_are_known_as_long_as_a_channel_may_be_late() {
        let mut copies = copies::<3>();
        assert!(is_first(&mut copies, 2, 7, 0));
        assert!(!is_first(&mut copies, 0, 7, 100));
        assert!(!is_first(&mut copies, 1, 7, 500));
    }

    /// A bus that was cut comes back ahead of the other one, which then breaks.
    #[test]
    fn a_channel_that_was_cut_takes_over() {
        // 64 and 128 look like a late burst, see [CATCH_UP_MAX]
        for cut in [1, 31, 32, 62, 63, 65, 100, 127, 129, 1000] {
            let mut copies = copies::<2>();
            for number in 0..80 {
                assert!(is_first(&mut copies, 0, number, 0));
                assert!(!is_first(&mut copies, 1, number, 0));
            }
            for number in 80..80 + cut {
                assert!(is_first(&mut copies, 0, number, 1));
            }
            for number in 80 + cut..200 + cut {
                assert!(is_first(&mut copies, 1, number, 2), "{number} after {cut}");
            }
        }
    }

    #[test]
    fn a_cut_of_64_frames_costs_no_more_than_the_time_to_catch_up() {
        let mut copies = copies::<2>();
        for number in 0..80 {
            assert!(is_first(&mut copies, 0, number, 0));
            assert!(!is_first(&mut copies, 1, number, 0));
        }
        for number in 80..144 {
            assert!(is_first(&mut copies, 0, number, 1));
        }
        for number in 144..400 {
            assert!(is_first(&mut copies, 0, number, 2 + u64::from(number)));
            assert!(!is_first(&mut copies, 1, number, 2 + u64::from(number)));
        }
        assert!(is_first(&mut copies, 1, 400, 402));
    }

    #[test]
    fn counts_that_start_again_are_new_frames() {
        let mut copies = copies::<2>();
        for number in 0..6 {
            assert!(is_first(&mut copies, 0, number, 0));
            assert!(!is_first(&mut copies, 1, number, 0));
        }
        for number in 0..6 {
            assert!(is_first(&mut copies, 1, number, 200));
            assert!(!is_first(&mut copies, 0, number, 200));
        }
    }

    #[test]
    fn a_silent_channel_shows_in_the_health() {
        let mut copies = copies::<2>();
        assert_eq!(copies.health(at(0)), [CanBusHealth::default(); 2]);
        for number in 0..4 {
            is_first(&mut copies, 0, number, 0);
            is_first(&mut copies, 1, number, 0);
        }
        assert!(copies.health(at(1)).iter().all(|health| health.works));
        for number in 4..10 {
            is_first(&mut copies, 0, number, 10);
        }
        // nobody sends any more: that is no fault of a bus, but bus 1 missed six frames
        let [first, second] = copies.health(at(2000));
        assert!(first.works);
        assert_eq!((second.works, second.missing), (false, 6));
        is_first(&mut copies, 1, 10, 2001);
        assert!(copies.health(at(2001))[1].works);
    }
}
