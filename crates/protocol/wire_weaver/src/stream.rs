//! Positions of counted and reliable streams (API-30) that every side names: the [Run] an item arrives in, the
//! [Cause] of a gap, the [Cursor] a reader resumes from and the [Session] a stream is in; with `std`, the
//! [Positioned] items a local trait gives (CLT-77).

/// The two runs of positions of a resumed reliable stream, each delivered in order: the live run (the newest event
/// the device had at the resume and everything after it) and the backfill run (the backlog up to where the live run
/// starts). Streams that were not resumed only have a live run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Run {
    Live,
    Backfill,
}

/// Whose loss a gap is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cause {
    /// The device dropped the units (producer overflow, store full, no host): `lost` in a head.
    Device,
    /// Lost on the link: a jump of the position that `lost` doesn't explain.
    Link,
    /// The device's store didn't keep them for a resume.
    Store,
    /// The host's own queue was full.
    Host,
}

/// Where a reader of a counted or reliable stream is: the session and the position of the next unit it wants.
/// Saved with the data, it resumes the stream later (`name_resume` of a local trait or of the client).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cursor {
    /// Session the positions belong to: they start over in each.
    pub session: u32,
    /// Position of the next unit.
    pub pos: u64,
}

/// How a counted or reliable stream was opened or resumed: the first item of its [Positioned] items, again after
/// each resume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Session {
    /// Session the stream is in now.
    pub session: u32,
    /// Oldest position kept for a resume, `live_from` when nothing is kept.
    pub oldest: u64,
    /// Where the live run starts: the newest unit kept, or the next one.
    pub live_from: u64,
    /// Where the backfill run starts, `None` without one; it ends at `live_from`.
    pub resume_from: Option<u64>,
    /// A resume's: the cursor's session, when the stream is in another one now (positions start over).
    pub ended: Option<u32>,
}

impl Session {
    /// A new session, or a resume without backfill: nothing kept before `live_from`.
    pub const fn new(session: u32, live_from: u64) -> Self {
        Session {
            session,
            oldest: live_from,
            live_from,
            resume_from: None,
            ended: None,
        }
    }
}

/// One item of a counted or reliable stream opened through a local trait (CLT-77), as the client's
/// `StreamEvent` gives it: a value at its position, a gap, or a change of session.
///
/// The first item is [Positioned::Session]. `Tf` is the time of an item: the event head's [Second], or the full
/// time point of a timed batched stream.
#[cfg(feature = "std")]
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Positioned<T, Tf = Second> {
    /// The stream was opened or resumed: positions from here on are in this session.
    Session(Session),
    /// A value at position `pos` (of its first unit) in its `run`, `units` long.
    Item {
        pos: u64,
        units: u64,
        /// Device time of the first unit, when there is one.
        t: Option<Tf>,
        /// The device's clock restarted before this item (a reboot): its boot number.
        clock_epoch: Option<u32>,
        run: Run,
        value: T,
    },
    /// `units` from `at` on are missing in `run`, and whose loss it is.
    Gap {
        run: Run,
        at: u64,
        units: u64,
        cause: Cause,
    },
    /// The backfill run caught up with the live run: one run from here on.
    BackfillDone,
    /// The link went down: a [Positioned::Session] follows when the stream resumes by itself.
    Disconnected,
}

#[cfg(feature = "std")]
impl<T, Tf> Positioned<T, Tf> {
    /// A value of one unit at `pos` in the live run, without a time.
    pub const fn item(pos: u64, value: T) -> Self {
        Positioned::Item {
            pos,
            units: 1,
            t: None,
            clock_epoch: None,
            run: Run::Live,
            value,
        }
    }

    /// The same item with its value turned by `f`; gaps and changes of session as they are.
    ///
    /// # Errors
    ///
    /// The error of `f`.
    pub fn try_map<U, E>(self, f: impl FnOnce(T) -> Result<U, E>) -> Result<Positioned<U, Tf>, E> {
        self.try_map_timed(|t, value| Ok((t, f(value)?)))
    }

    /// The same item with its time and value turned by `f`: a timed batched stream's time moved into its value
    /// (CLT-89); gaps and changes of session as they are.
    ///
    /// # Errors
    ///
    /// The error of `f`.
    pub fn try_map_timed<U, Tu, E>(
        self,
        f: impl FnOnce(Option<Tf>, T) -> Result<(Option<Tu>, U), E>,
    ) -> Result<Positioned<U, Tu>, E> {
        Ok(match self {
            Positioned::Session(session) => Positioned::Session(session),
            Positioned::Item {
                pos,
                units,
                t,
                clock_epoch,
                run,
                value,
            } => {
                let (t, value) = f(t, value)?;
                Positioned::Item {
                    pos,
                    units,
                    t,
                    clock_epoch,
                    run,
                    value,
                }
            }
            Positioned::Gap {
                run,
                at,
                units,
                cause,
            } => Positioned::Gap {
                run,
                at,
                units,
                cause,
            },
            Positioned::BackfillDone => Positioned::BackfillDone,
            Positioned::Disconnected => Positioned::Disconnected,
        })
    }
}

/// Device time of an item, re-exported for generated code.
#[cfg(feature = "std")]
pub use ww_si::Second;
/// A timed item of a plain batched stream (`Timed<T, Tf>`, `Tf` the full point of the stream's `Tm`), and the
/// trait that names that point, re-exported for generated code.
#[cfg(feature = "std")]
pub use ww_si::{TimePoint, Timed};
