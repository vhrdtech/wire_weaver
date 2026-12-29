//! How long the frames of a node wait before they go on the bus (TR-50): a probe for debugging a bus. A driver keeps one
//! [TxWaits] per controller, gives every frame a marker of its own and reports the controller's TX events to it.
//!
//! The controller sends a node's frames in the order they were queued (its TX FIFO), so its events come in that order
//! too, one for each frame that was acknowledged. [TxWaits] keeps the frames in the controller in the same order. An
//! event names its frame by the marker, and the frames before it that got no event were cancelled, or their event was
//! lost. So a lost event never moves the time of one frame to another.
//!
//! What a driver does, all of it with interrupts masked:
//!
//! 1. Before it queues a frame, it reports the events that wait ([TxWaits::started]), takes a marker
//!    ([TxWaits::queued]) and puts it in the frame. When the controller refuses the frame, [TxWaits::refused].
//! 2. In the interrupt, it reports each event ([TxWaits::started]) and passes the stamp it gets back on.
//! 3. After it cancelled the waiting frames, [TxWaits::cancelled], or [TxWaits::taken_back] when it sends them again
//!    later. After a reset of the controller, which empties the FIFO at once, [TxWaits::dropped].
//! 4. Before somebody reads the numbers of a controller without a waiting frame, [TxWaits::idle].

use wire_weaver::prelude::{RefVec, UNib32};
use ww_chorus_api as api;
use ww_client_server::ww_si::{Count, Micros, units};
use ww_link::can::PRIORITY_LEVELS;

use super::TxStamp;
use crate::Priority;
use crate::time::Instant;

/// A number of frames.
pub type Frames = Count<units::Frame, u32>;

/// Buckets of a [Histogram].
pub const BUCKETS: usize = 14;

/// Where the second bucket starts, in µs. Each later one starts at twice the one before.
const SECOND_BUCKET: u32 = 32;

/// How long a controller has had no waiting frame before a frame without an event counts as one whose event was lost.
/// The controller may store the event a moment after it ends the request, and this is far longer than that.
const SETTLED_AFTER: Micros<u64> = Micros::new(1000);

/// How many frames waited for how long: a number of frames for each bucket. Bucket 0 holds the waits below 32 µs, each
/// later one starts at a power of two, and the last one, from 131 072 µs on, has no end.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Histogram(pub [u32; BUCKETS]);

impl Histogram {
    const EMPTY: Histogram = Histogram([0; BUCKETS]);

    /// The shortest wait of `bucket`, in µs.
    pub const fn start_of(bucket: usize) -> u32 {
        match bucket {
            0 => 0,
            _ => SECOND_BUCKET << (bucket - 1),
        }
    }

    /// The bucket of a wait of `us`.
    const fn bucket_of(us: u32) -> usize {
        if us < SECOND_BUCKET {
            return 0;
        }
        let bucket = (us.ilog2() - SECOND_BUCKET.ilog2()) as usize + 1;
        if bucket < BUCKETS {
            bucket
        } else {
            BUCKETS - 1
        }
    }

    fn add(&mut self, wait: Micros<u32>) {
        if let Some(frames) = self.0.get_mut(Self::bucket_of(wait.get())) {
            *frames = frames.saturating_add(1);
        }
    }

    /// The buckets that hold a frame, in `room`.
    fn report<'a>(&self, room: &'a mut [api::WaitBucket; BUCKETS]) -> RefVec<'a, api::WaitBucket> {
        let mut used = 0;
        for (bucket, &frames) in self.0.iter().enumerate() {
            if frames > 0
                && let Some(place) = room.get_mut(used)
            {
                *place = api::WaitBucket {
                    from: Micros::new(UNib32(Self::start_of(bucket))),
                    frames: Count::new(UNib32(frames)),
                };
                used += 1;
            }
        }
        RefVec::Slice {
            slice: room.get(..used).unwrap_or_default(),
        }
    }
}

/// The frame that waited longest.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Longest {
    /// Its 29-bit identifier.
    pub id: u32,
    /// From the call of `send` to the request to the controller.
    pub before: Micros<u32>,
    /// From that request to its start on the wire.
    pub in_controller: Micros<u32>,
}

impl Longest {
    fn total(&self) -> u64 {
        u64::from(self.before.get()) + u64::from(self.in_controller.get())
    }
}

/// The numbers of one priority, since the start or the last [TxWaits::reset]. Counts stop at `u32::MAX`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LevelWaits {
    /// Frames that went out and whose start is known. The histograms hold these.
    pub started: Frames,
    /// Frames given up: cancelled in the controller, or without room in it for too long.
    pub never_sent: Frames,
    /// Frames whose event was lost. They went out, but nobody knows when.
    pub events_lost: Frames,
    /// From the call of `send` to the request to the controller.
    pub before: Histogram,
    /// From the request to the start on the wire.
    pub in_controller: Histogram,
    /// The longest of both together.
    pub longest: Option<Longest>,
}

impl LevelWaits {
    /// No frame yet.
    pub const NONE: LevelWaits = LevelWaits {
        started: Frames::new(0),
        never_sent: Frames::new(0),
        events_lost: Frames::new(0),
        before: Histogram::EMPTY,
        in_controller: Histogram::EMPTY,
        longest: None,
    };

    fn add(&mut self, frame: Longest) {
        count(&mut self.started);
        self.before.add(frame.before);
        self.in_controller.add(frame.in_controller);
        if self.longest.is_none_or(|l| l.total() < frame.total()) {
            self.longest = Some(frame);
        }
    }

    /// The numbers as the API sends them, for a getter of `ww_chorus_api::TxWaits::waits`. The server keeps `room`,
    /// because the answer borrows from it.
    pub fn report<'a>(&self, room: &'a mut ReportRoom) -> api::PriorityWaits<'a> {
        api::PriorityWaits {
            started: Count::new(UNib32(self.started.get())),
            never_sent: Count::new(UNib32(self.never_sent.get())),
            events_lost: Count::new(UNib32(self.events_lost.get())),
            longest: self.longest.map(|longest| api::LongestWait {
                id: api::CanFrameId::from_raw(longest.id),
                before: Micros::new(UNib32(longest.before.get())),
                in_controller: Micros::new(UNib32(longest.in_controller.get())),
            }),
            before: self.before.report(&mut room.before),
            in_controller: self.in_controller.report(&mut room.in_controller),
        }
    }
}

/// Room for the buckets of one [LevelWaits::report].
#[derive(Copy, Clone, Debug)]
pub struct ReportRoom {
    before: [api::WaitBucket; BUCKETS],
    in_controller: [api::WaitBucket; BUCKETS],
}

impl ReportRoom {
    pub const fn new() -> Self {
        let empty = api::WaitBucket {
            from: Micros::new(UNib32(0)),
            frames: Count::new(UNib32(0)),
        };
        ReportRoom {
            before: [empty; BUCKETS],
            in_controller: [empty; BUCKETS],
        }
    }
}

impl Default for ReportRoom {
    fn default() -> Self {
        Self::new()
    }
}

/// A frame in the controller.
#[derive(Copy, Clone)]
struct Frame {
    called: Instant,
    queued: Instant,
    id: u32,
    /// The mark the caller of `send` gave, for its stamp.
    mark: Option<u8>,
    without_event: WithoutEvent,
}

/// What it means when a frame gets no event.
#[derive(Copy, Clone, PartialEq, Eq)]
enum WithoutEvent {
    /// The event was lost
    Lost,
    /// The frame was cancelled and never went out
    NeverSent,
    /// The frame was cancelled and is queued again as another one, which is counted
    TakenBack,
}

/// The waits of one controller's frames by priority, and the frames in the controller now.
///
/// `FRAMES` is a power of two, at most 128, and larger than the TX FIFO: 8 for the 3 elements of a G0, 64 for the 32
/// elements of an H7. Keep it in a `static`.
pub struct TxWaits<const FRAMES: usize> {
    levels: [LevelWaits; PRIORITY_LEVELS],
    /// The frame with marker `m` is in slot `m % FRAMES`.
    frames: [Frame; FRAMES],
    /// The marker of the oldest frame. Markers count up and wrap, so the frames in the controller have the ones from
    /// here on.
    oldest: u8,
    len: u8,
    /// Since when the controller has had no waiting frame, as far as [TxWaits::idle] saw.
    idle_since: Option<Instant>,
    marks_lost: Frames,
}

impl<const FRAMES: usize> TxWaits<FRAMES> {
    /// Without a frame.
    pub const fn new() -> Self {
        const {
            assert!(
                FRAMES.is_power_of_two(),
                "a marker finds its slot after it wrapped"
            );
            assert!(FRAMES <= 128, "a marker names one frame");
        }
        let empty = Frame {
            called: Instant::from_micros(0),
            queued: Instant::from_micros(0),
            id: 0,
            mark: None,
            without_event: WithoutEvent::Lost,
        };
        TxWaits {
            levels: [LevelWaits::NONE; PRIORITY_LEVELS],
            frames: [empty; FRAMES],
            oldest: 0,
            len: 0,
            idle_since: None,
            marks_lost: Frames::new(0),
        }
    }

    /// A frame goes to the controller at `now`, whose `send` was called at `called`. Returns the marker to put in the
    /// frame. `mark` is the one the caller gave, which comes back with its stamp.
    pub fn queued(&mut self, id: u32, mark: Option<u8>, called: Instant, now: Instant) -> u8 {
        if usize::from(self.len) >= FRAMES {
            // Only lost events can fill it: it is larger than the FIFO.
            self.end_oldest();
        }
        let marker = self.oldest.wrapping_add(self.len);
        if let Some(slot) = self.frames.get_mut(usize::from(marker) % FRAMES) {
            *slot = Frame {
                called,
                queued: now,
                id,
                mark,
                without_event: WithoutEvent::Lost,
            };
        }
        self.len += 1;
        self.idle_since = None;
        marker
    }

    /// The controller didn't take the frame [TxWaits::queued] was called for last.
    pub fn refused(&mut self) {
        self.len = self.len.saturating_sub(1);
    }

    /// `send` gave up a frame that never got into the controller.
    pub fn given_up(&mut self, id: u32) {
        count(&mut self.level(id).never_sent);
    }

    /// The controller's event: the frame with `marker` started on the wire at `started` and was acknowledged. Returns
    /// the stamp to pass on, for a frame that was sent with a mark. A marker of no frame in the controller is ignored.
    pub fn started(&mut self, marker: u8, started: Instant) -> Option<TxStamp> {
        let before_it = marker.wrapping_sub(self.oldest);
        if before_it >= self.len {
            return None;
        }
        for _ in 0..before_it {
            self.end_oldest();
        }
        let frame = self.take_oldest()?;
        // One that was cancelled and got through all the same went out, so it counts here.
        self.level(frame.id).add(Longest {
            id: frame.id,
            before: micros(frame.called, frame.queued),
            in_controller: micros(frame.queued, started),
        });
        let mark = frame.mark?;
        Some(TxStamp { mark, started })
    }

    /// Every frame in the controller was cancelled. One that is on the wire may still get through, and then its event
    /// comes: a frame counts as never sent once a later frame's event shows that it got none, or with
    /// [TxWaits::idle].
    pub fn cancelled(&mut self) {
        self.cancel(self.len, WithoutEvent::NeverSent);
    }

    /// [Self::cancelled] for all but the `newest` frames.
    pub fn cancelled_all_but(&mut self, newest: usize) {
        let newest = u8::try_from(newest).unwrap_or(u8::MAX);
        self.cancel(self.len.saturating_sub(newest), WithoutEvent::NeverSent);
    }

    /// Every frame in the controller was cancelled, and goes back to it later with a [TxWaits::queued] of its own. One
    /// that gets through all the same counts as started, the others aren't counted here.
    pub fn taken_back(&mut self) {
        self.cancel(self.len, WithoutEvent::TakenBack);
    }

    /// The `oldest` frames. One that was cancelled before stays what it is.
    fn cancel(&mut self, oldest: u8, without_event: WithoutEvent) {
        for place in 0..oldest {
            let marker = self.oldest.wrapping_add(place);
            if let Some(frame) = self.frames.get_mut(usize::from(marker) % FRAMES)
                && frame.without_event == WithoutEvent::Lost
            {
                frame.without_event = without_event;
            }
        }
    }

    /// The controller was reset and has dropped every frame. Report the events that wait before.
    pub fn dropped(&mut self) {
        self.cancelled();
        while self.len > 0 {
            self.end_oldest();
        }
    }

    /// The controller has no waiting frame at `now`, and its events were reported. A frame left over got no event. It
    /// counts from the first call at least 1 ms after another one, with no frame queued in between: an event may come
    /// just after the frame ended.
    pub fn idle(&mut self, now: Instant) {
        if self.len == 0 {
            return;
        }
        let since = *self.idle_since.get_or_insert(now);
        if now.as_micros().saturating_sub(since.as_micros()) >= SETTLED_AFTER.get() {
            while self.len > 0 {
                self.end_oldest();
            }
        }
    }

    /// The numbers of `priority`.
    pub fn of(&self, priority: Priority) -> LevelWaits {
        let level = self.levels.get(usize::from(priority.level()));
        level.copied().unwrap_or(LevelWaits::NONE)
    }

    /// Starts all numbers again at zero. The frames in the controller stay and count when they went out.
    pub fn reset(&mut self) {
        self.levels.fill(LevelWaits::NONE);
    }

    /// How many frames with a mark lost their event since the last call.
    pub fn take_marks_lost(&mut self) -> Frames {
        core::mem::replace(&mut self.marks_lost, Frames::new(0))
    }

    /// The oldest frame got no event.
    fn end_oldest(&mut self) {
        let Some(frame) = self.take_oldest() else {
            return;
        };
        let level = self.level(frame.id);
        match frame.without_event {
            WithoutEvent::NeverSent => count(&mut level.never_sent),
            WithoutEvent::TakenBack => {}
            WithoutEvent::Lost => {
                count(&mut level.events_lost);
                if frame.mark.is_some() {
                    count(&mut self.marks_lost);
                }
            }
        }
    }

    fn take_oldest(&mut self) -> Option<Frame> {
        self.len = self.len.checked_sub(1)?;
        let marker = self.oldest;
        self.oldest = marker.wrapping_add(1);
        self.frames.get(usize::from(marker) % FRAMES).copied()
    }

    /// The top three bits of a 29-bit identifier are the priority, 0 the most urgent ([ww_link::CanId]).
    fn level(&mut self, id: u32) -> &mut LevelWaits {
        &mut self.levels[PRIORITY_LEVELS - 1 - (id >> 26) as usize % PRIORITY_LEVELS]
    }
}

impl<const FRAMES: usize> Default for TxWaits<FRAMES> {
    fn default() -> Self {
        Self::new()
    }
}

/// Counts one more, up to `u32::MAX`.
fn count(frames: &mut Frames) {
    *frames = Frames::new(frames.get().saturating_add(1));
}

/// The time from `from` to `to`, zero when the stamp is a tick early, and at most 71 minutes.
fn micros(from: Instant, to: Instant) -> Micros<u32> {
    let us = to.as_micros().saturating_sub(from.as_micros());
    Micros::new(u32::try_from(us).unwrap_or(u32::MAX))
}
