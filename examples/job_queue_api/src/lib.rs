//! API of the job queue example: a print queue on the PC that many programs use at once (`examples/job_queue`).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::One;
use ww_si::units::Item;
use ww_si::{Fixed, Range};

// SOURCE_BUNDLE: this crate's model with exact_units' definitions in-line, which its introspection data leaves out
source_bundle!();

ww_si::unit! {
    /// A printed page, a counted base of this crate.
    pub struct Page = "page", base;
}

// --8<-- [start:root]
/// A print queue on the PC.
#[ww_api_root]
pub trait JobQueueApi {
    /// Queues a job of `pages` pages named `name`, returns its id
    #[effect(edit)]
    fn submit(name: &'i str, pages: Fixed<Page, One, u16, Range<1, 500>>) -> JobId;
    /// Cancels a waiting job; only the user who submitted it may
    #[effect(edit)]
    fn cancel(job: JobId) -> Result<(), QueueError>;
    /// How many jobs and pages wait
    #[effect(read)]
    fn queued() -> Queued;
    /// The user the service sees calling, 0 for a caller without one
    #[effect(read)]
    fn whoami() -> UserId;
    /// Holds the queue: nothing prints until this client calls `release` or leaves
    #[effect(edit)]
    fn hold();
    /// Lets go of this client's hold
    #[effect(edit)]
    fn release();
    /// Removes every waiting job, whoever submitted it
    #[effect(destructive)]
    fn clear();
    /// Whether the printer takes no jobs; every client sees a change
    #[effect(edit)]
    property!(rw+observe paused: bool);
    /// Every job as it is printed
    stream!(printed: JobId);
}
// --8<-- [end:root]

/// The pages of one job: 1 to 500.
pub type Pages = Fixed<Page, One, u16, Range<1, 500>>;

/// A job, from its submit on.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq, Hash)
)]
pub struct JobId(pub u32);

/// A user of the PC, as the operating system names them.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct UserId(pub u32);

/// What waits in the queue.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct Queued {
    pub jobs: Fixed<Item, One, u16>,
    pub pages: Fixed<Page, One, u32>,
}

/// Why the queue refused.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Eq), ww_repr = u4)]
pub enum QueueError {
    /// No job waits with this id: it was printed, cancelled or never submitted.
    NoSuchJob,
    /// The job is another user's.
    NotYours,
}

ww_api::api_error!(QueueError);

impl core::fmt::Display for QueueError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            QueueError::NoSuchJob => write!(f, "no such job"),
            QueueError::NotYours => write!(f, "the job is another user's"),
            QueueError::Unknown(n) => write!(f, "unknown error {n}"),
        }
    }
}

impl core::error::Error for QueueError {}
