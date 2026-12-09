//! Positions of counted and reliable streams (API-30) that every side names: the [Run] an item arrives in and the
//! [Cause] of a gap.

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
