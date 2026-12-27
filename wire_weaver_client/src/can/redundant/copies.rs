//! Which of the frames that the channels bring are copies, for a reader without the controllers' timestamps.
//!
//! It is the firmware's [CopyMatcher], one for each stream, the frames of one source and priority. A PC learns of a
//! frame when the adapter's driver hands it over, and one adapter may do that much later than another, many frames at
//! once. So a frame is taken to have come at any time within [LATE_MAX], and the matcher is left to go by the counts.
//! It keeps [KNOWN_FRAMES] of the stream: a count is then in it once at most, and a new frame never passes for the one
//! 64 before it.
//!
//! A channel further behind than that is followed by its own order through the frames of the last [LATE_MAX]. It gives
//! nothing until it brings a frame that is none of them.

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use wire_weaver::Priority;
use wire_weaver::lifecycle::Instant;
use wire_weaver::shrink_wrap::prelude::*;
use ww_chorus::ChorusMessage;
use ww_link::can::redundant::{Arrival, CameAt, CanBusHealth, CopyFrame, CopyMatcher, CopyWindow};
use ww_link::can::{ALL, CanId};

use crate::can::{CanFrame, RxFramer};

/// How much later than another channel one may bring a frame.
pub(super) const LATE_MAX: Duration = Duration::from_millis(500);

/// How long the frames of a channel that is more than [KNOWN_FRAMES] behind are dropped when nothing but their count
/// tells them from new ones: the node sends the same bytes again and again. A channel that was cut and comes back
/// looks the same then, and is taken for level after this and [KNOWN_FRAMES] at most.
const CATCH_UP_MAX: Duration = Duration::from_millis(100);

/// Frames known of each stream: the most in which a 6-bit count is unique.
const KNOWN_FRAMES: usize = 63;

/// Frames of a stream remembered for a channel that is further behind: those of [LATE_MAX] on a busy bus.
const PASSED_MAX: usize = 1 << 14;

/// The longest message that is looked into for a time sync, which has 8 bytes.
const SYNC_LEN_MAX: usize = 64;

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
    heard: Option<Instant>,
    /// The number of the frame after the last one it brought: 0 for a channel that is late from the first frame on
    next: u64,
    /// Its frames are dropped until then, see [CATCH_UP_MAX]
    catches_up_until: Option<Instant>,
}

/// A frame that was passed on.
#[derive(Copy, Clone)]
struct Passed {
    count: u8,
    content: u64,
    at: Instant,
}

struct Stream<const N: usize> {
    copies: CopyMatcher<N, KNOWN_FRAMES>,
    /// The last frames passed on, the oldest first
    passed: VecDeque<Passed>,
    /// How often each content is in `passed`
    contents: HashMap<u64, u32>,
    /// The number of the next frame passed on
    next: u64,
    places: [Place; N],
}

/// A frame as the streams compare it.
struct Compared<'f> {
    key: StreamKey,
    count: u8,
    copy: CopyFrame<'f>,
    /// Hash of all that its copies have in common but the count
    content: u64,
}

impl<'f> Compared<'f> {
    /// `None` for a frame of another protocol.
    fn new(frame: &'f CanFrame, bus: usize) -> Option<Self> {
        if !frame.extended {
            return None;
        }
        let id = CanId::from_raw(frame.id)?;
        // each bus has a sync of its own, with the start of the last one there
        let data: &[u8] = if is_sync(frame, id) {
            &[]
        } else {
            frame.data()
        };
        let mut hasher = DefaultHasher::new();
        (CanId { count: 0, ..id }.to_raw(), data).hash(&mut hasher);
        Some(Compared {
            key: (id.source, id.priority.level()),
            count: id.count,
            copy: CopyFrame {
                bus,
                id: frame.id,
                extended: frame.extended,
                data,
            },
            content: hasher.finish(),
        })
    }
}

/// Whether `frame` is a time sync of Chorus.
fn is_sync(frame: &CanFrame, id: CanId) -> bool {
    if id.destination != ALL || id.priority != Priority::HIGHEST {
        return false;
    }
    let mut framer = RxFramer::new(frame.format(), SYNC_LEN_MAX);
    if framer.stage_with(0, id.head, frame.data()).is_err() {
        return false;
    }
    framer.reassemble();
    framer.message().is_some_and(|(kind, message)| {
        kind == ww_link::Kind::Data1 as u8
            && matches!(
                ChorusMessage::from_ww_bytes(message),
                Ok(ChorusMessage::TimeSync(_))
            )
    })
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

/// Whether `frame` goes before `other`, a frame of the same stream.
pub(super) fn precedes(frame: &CanFrame, other: &CanFrame) -> bool {
    let of = |frame: &CanFrame| CopyFrame {
        bus: 0,
        id: frame.id,
        extended: frame.extended,
        data: &[],
    };
    of(frame).precedes(&of(other))
}

impl<const N: usize> Copies<N> {
    pub(super) fn new(window: CopyWindow) -> Self {
        Copies {
            window,
            streams: HashMap::new(),
        }
    }

    /// What `frame` of channel `bus`, looked at at `now`, is.
    pub(super) fn look(&self, bus: usize, frame: &CanFrame, now: Instant) -> Arrival {
        let Some(frame) = Compared::new(frame, bus) else {
            return Arrival::First { gap: false };
        };
        match self.streams.get(&frame.key) {
            None => Arrival::First { gap: true },
            Some(stream) if stream.old(&frame, now).is_some() => Arrival::Copy,
            Some(stream) => stream.copies.look(&frame.copy, came_at(now)),
        }
    }

    /// [Self::look], and takes the frame in: pass it on when it is the [first](Arrival::First).
    pub(super) fn take(&mut self, bus: usize, frame: &CanFrame, now: Instant) -> Arrival {
        let Some(frame) = Compared::new(frame, bus) else {
            return Arrival::First { gap: false };
        };
        let window = self.window;
        let stream = self
            .streams
            .entry(frame.key)
            .or_insert_with(|| Box::new(Stream::new(window)));
        stream.take(&frame, now)
    }

    /// Whether a channel of those that `can_bring` something may still bring frames that go before `frame`, the first copy after a
    /// gap: it was heard on the stream a short time ago and did not bring `frame` either.
    pub(super) fn may_fill_gap(
        &self,
        frame: &CanFrame,
        now: Instant,
        can_bring: &[bool; N],
    ) -> bool {
        let Some(frame) = Compared::new(frame, 0) else {
            return false;
        };
        let is_recent = |place: &Place| {
            let heard = place.heard;
            heard.is_some_and(|heard| now.saturating_duration_since(heard) <= LATE_MAX)
        };
        self.streams.get(&frame.key).is_some_and(|stream| {
            let mut places = stream.places.iter().enumerate();
            places.any(|(bus, place)| can_bring[bus] && is_recent(place))
        })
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
            passed: VecDeque::new(),
            contents: HashMap::new(),
            next: 0,
            places: [Place::default(); N],
        }
    }

    /// The number of the oldest frame in `passed`.
    fn oldest(&self) -> u64 {
        self.next - self.passed.len() as u64
    }

    /// The number of `frame` when its channel is late with it, and too far behind for the matcher to tell. Frames that
    /// the channel lost itself are skipped.
    fn old(&self, frame: &Compared<'_>, now: Instant) -> Option<u64> {
        let place = &self.places[frame.copy.bus];
        if self.next - place.next < KNOWN_FRAMES as u64 {
            return None;
        }
        let oldest = self.oldest();
        let brought = place.next.saturating_sub(oldest);
        let brought = usize::try_from(brought).expect("an index of a queue");
        let mut after = self.passed.iter().enumerate().skip(brought);
        let (index, _) = after.find(|(_, passed)| {
            passed.count == frame.count
                && passed.content == frame.content
                && now.saturating_duration_since(passed.at) <= LATE_MAX
        })?;
        let is_only_one = self.contents.get(&frame.content) == Some(&1);
        let has_time = place.catches_up_until.is_none_or(|until| now < until);
        (is_only_one || has_time).then_some(oldest + index as u64)
    }

    fn take(&mut self, frame: &Compared<'_>, now: Instant) -> Arrival {
        let old = self.old(frame, now);
        let is_only_one = self.contents.get(&frame.content) == Some(&1);
        let place = &mut self.places[frame.copy.bus];
        place.heard = Some(now);
        if let Some(number) = old {
            place.next = number + 1;
            if !is_only_one {
                place.catches_up_until.get_or_insert(now + CATCH_UP_MAX);
            }
            if self.next - number <= KNOWN_FRAMES as u64 {
                // the matcher knows it too, and counts who brought it
                self.copies.take(&frame.copy, came_at(now));
            }
            return Arrival::Copy;
        }
        place.catches_up_until = None;
        let arrival = self.copies.take(&frame.copy, came_at(now));
        match arrival {
            Arrival::First { .. } => {
                self.push(Passed {
                    count: frame.count,
                    content: frame.content,
                    at: now,
                });
                self.places[frame.copy.bus].next = self.next;
            }
            Arrival::Copy | Arrival::Repeat => {
                let known = self.passed.len().saturating_sub(KNOWN_FRAMES);
                let mut known = self.passed.iter().enumerate().skip(known);
                if let Some((index, _)) = known.find(|(_, passed)| passed.count == frame.count) {
                    let next = self.oldest() + index as u64 + 1;
                    let place = &mut self.places[frame.copy.bus];
                    place.next = place.next.max(next);
                }
            }
            Arrival::Late => {}
        }
        arrival
    }

    /// Remembers a frame that is passed on, and forgets those that no channel may bring any more.
    fn push(&mut self, frame: Passed) {
        while let Some(oldest) = self.passed.front().copied() {
            let is_late = frame.at.saturating_duration_since(oldest.at) > LATE_MAX;
            if !is_late && self.passed.len() < PASSED_MAX {
                break;
            }
            self.passed.pop_front();
            if let Some(times) = self.contents.get_mut(&oldest.content) {
                *times -= 1;
                if *times == 0 {
                    self.contents.remove(&oldest.content);
                }
            }
        }
        *self.contents.entry(frame.content).or_default() += 1;
        self.passed.push_back(frame);
        self.next += 1;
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
        frame_with(number, &number.to_le_bytes())
    }

    fn frame_with(number: u32, data: &[u8]) -> CanFrame {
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
        CanFrame::new(id.to_raw(), true, data).unwrap()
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
        for cut in [1, 31, 32, 62, 63, 64, 65, 100, 127, 128, 129, 1000] {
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

    /// The adapter's queue overflowed: the first frames of its burst are lost, and some in the middle.
    #[test]
    fn a_burst_with_lost_frames_is_dropped() {
        for lost in [1, 5, 63, 64, 65, 130] {
            let mut copies = copies::<2>();
            for number in 0..=10 {
                assert!(is_first(&mut copies, 0, number, 0));
                assert!(!is_first(&mut copies, 1, number, 0));
            }
            for number in 11..=200 {
                assert!(is_first(&mut copies, 1, number, u64::from(number) / 8));
            }
            for number in (11 + lost..=200).filter(|number| number % 50 != 0) {
                assert!(
                    !is_first(&mut copies, 0, number, 30),
                    "{number}, {lost} lost"
                );
            }
            for number in 201..400 {
                assert!(
                    is_first(&mut copies, 1, number, 31),
                    "{number}, {lost} lost"
                );
                assert!(
                    !is_first(&mut copies, 0, number, 31),
                    "{number}, {lost} lost"
                );
            }
        }
    }

    /// It stays 100 frames behind for a second, from its first frame on.
    #[test]
    fn a_channel_that_stays_behind_gives_nothing() {
        let mut copies = copies::<2>();
        for number in 0..1000u32 {
            assert!(is_first(&mut copies, 0, number, number.into()));
            if let Some(late) = number.checked_sub(100) {
                assert!(!is_first(&mut copies, 1, late, number.into()), "{late}");
            }
        }
        for number in 900..1000 {
            assert!(!is_first(&mut copies, 1, number, 1000), "{number}");
        }
        assert!(is_first(&mut copies, 1, 1000, 1001), "it is level");
    }

    /// Of a node that sends the same bytes all the time, a channel that was cut can't be told from a late one.
    #[test]
    fn a_cut_channel_of_equal_frames_is_level_after_the_time_to_catch_up() {
        let mut copies = copies::<2>();
        let mut take = |bus, number: u32, ms| {
            let arrival = copies.take(bus, &frame_with(number, &[7]), at(ms));
            matches!(arrival, Arrival::First { .. })
        };
        for number in 0..80 {
            assert!(take(0, number, 0));
            assert!(!take(1, number, 0));
        }
        for number in 80..300 {
            assert!(take(0, number, u64::from(number)));
        }
        // channel 0 breaks just now
        for number in 300..400 + 63 {
            take(1, number, u64::from(number));
        }
        for number in 400 + 63..600 {
            assert!(take(1, number, u64::from(number)), "{number}");
        }
    }

    /// The copies of a time sync tell the start of the last one on their own bus.
    #[test]
    fn copies_of_a_time_sync_do_not_count_as_differing() {
        let id = |number: u32| CanId {
            priority: Priority::HIGHEST,
            head: CanHeadBits {
                kind: MessageKind::Full,
                channel: 1,
            },
            packed: false,
            destination: ALL,
            source: 1,
            count: (number % 64) as u8,
        };
        // the kind of a sync is 11, that of the other message is not
        for (kind, is_same) in [(0xB0, true), (0x70, false)] {
            let mut copies = copies::<2>();
            for number in 0..100u32 {
                for bus in 0..2 {
                    let data = [kind | (number % 16) as u8, 0x30, 1, 2, 3, 4, 5, bus as u8];
                    let frame = CanFrame::new(id(number).to_raw(), true, &data).unwrap();
                    let arrival = copies.take(bus, &frame, at(number.into()));
                    assert_eq!(matches!(arrival, Arrival::First { .. }), bus == 0);
                }
            }
            for health in copies.health(at(2000)) {
                assert_eq!(health.differing == 0, is_same, "{health:?}");
            }
        }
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
