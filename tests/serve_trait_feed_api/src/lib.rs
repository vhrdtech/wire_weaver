//! API of the positioned stream tests of `tests/serve_trait` (CLT-77), with its local trait `Feed`: a change feed
//! and a job's progress, counted and reliable streams whose items come with positions and resume from a cursor.
use ww_api::prelude::*;

pub mod flood;

#[ww_api_root]
#[effect(edit)]
pub trait FeedApi {
    /// Each new change; a resume replays the ones the feed kept from the cursor on
    #[stream(Change, counted)]
    fn changes();
    /// The steps of `job`, `Err(FeedError::NoSuchJob)` for a job that doesn't exist
    #[stream(Step, reliable)]
    fn progress(job: Job) -> Result<Job, FeedError>;
}

/// A change, by its number.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct Change(pub u32);

/// A job, by its number.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct Job(pub u8);

/// A step of a job, by its number.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct Step(pub u8);

#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Eq), ww_repr = u4)]
pub enum FeedError {
    NoSuchJob,
}

ww_api::api_error!(FeedError);

impl core::fmt::Display for FeedError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            FeedError::NoSuchJob => write!(f, "no such job"),
            FeedError::Unknown(n) => write!(f, "unknown error {n}"),
        }
    }
}

impl core::error::Error for FeedError {}

/// `Feed`, the API as an async trait.
#[cfg(feature = "local")]
mod local {
    wire_weaver::ww_codegen!(crate::FeedApi, local_trait = "Feed",);
}
#[cfg(feature = "local")]
pub use local::{Feed, FeedByPath, FeedDyn};
