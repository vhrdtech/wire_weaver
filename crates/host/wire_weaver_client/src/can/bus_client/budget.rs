//! The default deadline of a bus request, from the bit rates and the frames that go over the bus.

use std::fmt;
use std::time::Duration;

use wire_weaver::shrink_wrap::prelude::ElementSize;
use ww_chorus::ww_chorus_api::BusBitRates;
use ww_link::Kind;

use crate::can::{CanFormat, TxFramer, frame_time};

/// The length a reply is taken for when its type has no fixed size.
const ASSUMED_REPLY_LEN: usize = 64;

/// The longest value a deadline has time for. The error of a call or a property may be longer: the margin covers it, or
/// the caller's own deadline does.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum ReplyLen {
    /// The type has a fixed size: no value is longer.
    UpTo(usize),
    /// The type has none: [ASSUMED_REPLY_LEN].
    Assumed,
}

impl ReplyLen {
    /// Of a value of `size`: its bits don't count the padding between its fields, which is less than the fields
    /// themselves, and a byte is for the tag of a `Result`.
    pub(super) const fn of(size: ElementSize) -> Self {
        match size {
            ElementSize::Sized { size_bits } => ReplyLen::UpTo(2 * size_bits.div_ceil(8) + 1),
            _ => ReplyLen::Assumed,
        }
    }

    pub(super) const fn bytes(self) -> usize {
        match self {
            ReplyLen::UpTo(bytes) => bytes,
            ReplyLen::Assumed => ASSUMED_REPLY_LEN,
        }
    }
}

/// How long a [BusRequest](super::BusRequest) waits for its answers, and what the time is for. Its `Display` prints the
/// sum with its parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusBudget {
    /// Until the time the request runs at.
    pub(super) until: Duration,
    /// Every request on the bus.
    pub(super) requests: Duration,
    /// One reply on the bus.
    pub(super) reply: Duration,
    pub(super) reply_len: ReplyLen,
    /// Replies there is time for.
    pub(super) replies: usize,
    /// The nodes work at the same time, so once.
    pub(super) handler: Duration,
    pub(super) margin: Duration,
    pub(super) rates: BusBitRates,
    /// Set by the caller, in place of the computed time.
    pub(super) given: Option<Duration>,
}

impl BusBudget {
    /// The time from sending the request to giving up on the nodes that did not answer.
    pub fn total(&self) -> Duration {
        self.until + self.answers()
    }

    /// [Self::total] without the wait for the time the request runs at.
    pub(super) fn answers(&self) -> Duration {
        self.given.unwrap_or_else(|| {
            let replies = u32::try_from(self.replies).unwrap_or(u32::MAX);
            self.requests + self.reply * replies + self.handler + self.margin
        })
    }
}

impl fmt::Display for BusBudget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.1?}", self.total())?;
        if !self.until.is_zero() {
            write!(f, ", {:.1?} of it until the request runs", self.until)?;
        }
        if self.given.is_some() {
            return write!(f, ", set by the caller");
        }
        let len = match self.reply_len {
            ReplyLen::UpTo(bytes) => format!("up to {bytes} bytes"),
            ReplyLen::Assumed => format!("{ASSUMED_REPLY_LEN} bytes assumed"),
        };
        write!(
            f,
            ": requests {:.1?}, {} replies of {:.1?} ({len}), {:.1?} in the nodes, margin {:.1?}, at {} kbit/s",
            self.requests,
            self.replies,
            self.reply,
            self.handler,
            self.margin,
            self.rates.nominal.get() / 1000,
        )?;
        if let Some(data) = self.rates.data {
            write!(f, " and {} kbit/s for data", data.get() / 1000)?;
        }
        Ok(())
    }
}

/// The longest time `message` takes on the bus.
///
/// # Errors
///
/// It is too long for the framer.
pub(in crate::can) fn message_time(
    format: CanFormat,
    rates: BusBitRates,
    message: &[u8],
) -> Result<Duration, String> {
    let frames = TxFramer::new(format).frames(Kind::Data1 as u8, message)?;
    let times = frames
        .iter()
        .map(|(_, frame)| frame_time::worst_case(true, frame.data().len(), rates));
    Ok(times.sum())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::can::BitRate;

    fn budget() -> BusBudget {
        BusBudget {
            until: Duration::ZERO,
            requests: Duration::from_micros(300),
            reply: Duration::from_micros(200),
            reply_len: ReplyLen::UpTo(5),
            replies: 12,
            handler: Duration::from_millis(2),
            margin: Duration::from_millis(20),
            rates: BusBitRates {
                nominal: BitRate::new(500_000),
                data: None,
            },
            given: None,
        }
    }

    #[test]
    fn a_budget_says_what_its_time_is_for() {
        assert_eq!(budget().total(), Duration::from_micros(24_700));
        assert_eq!(
            budget().to_string(),
            "24.7ms: requests 300.0µs, 12 replies of 200.0µs (up to 5 bytes), 2.0ms in the nodes, margin 20.0ms, \
             at 500 kbit/s"
        );
    }

    #[test]
    fn a_given_deadline_starts_when_the_request_runs() {
        let budget = BusBudget {
            until: Duration::from_millis(100),
            given: Some(Duration::from_millis(5)),
            ..budget()
        };
        assert_eq!(budget.total(), Duration::from_millis(105));
        assert_eq!(
            budget.to_string(),
            "105.0ms, 100.0ms of it until the request runs, set by the caller"
        );
    }

    #[test]
    fn a_message_of_several_frames_takes_the_time_of_each() {
        let rates = budget().rates;
        let one = message_time(CanFormat::Classic, rates, &[0; 3]).unwrap();
        let more = message_time(CanFormat::Classic, rates, &[0; 40]).unwrap();
        assert!(
            more > one * 5,
            "{more:?} for five frames and more of {one:?}"
        );
    }
}
