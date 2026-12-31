//! What a node's API shows of its schedule: the types of [ww_chorus_api::SlotSchedule], from those of this module.

use wire_weaver::prelude::UNib32;
use ww_chorus::ww_chorus_api as api;
use ww_client_server::ww_si::{Count, Index, Micros, units};

use super::{Cause, OwnSlotStats, Sending};

impl From<Sending> for api::Sending {
    fn from(sending: Sending) -> Self {
        match sending {
            Sending::Slots => api::Sending::Slots,
            Sending::Ordinary(cause) => api::Sending::Ordinary(cause.into()),
        }
    }
}

impl From<Cause> for api::Cause {
    fn from(cause: Cause) -> Self {
        match cause {
            Cause::Waiting => api::Cause::Waiting,
            Cause::BusUnknown => api::Cause::BusUnknown,
            Cause::NoNodeId => api::Cause::NoNodeId,
            Cause::OtherFormat => api::Cause::OtherFormat,
            Cause::NoRateSwitch => api::Cause::NoRateSwitch,
            Cause::TooSlow => api::Cause::TooSlow,
            Cause::TooManySlots => api::Cause::TooManySlots,
            Cause::NoClock => api::Cause::NoClock,
            Cause::ClockOff => api::Cause::ClockOff,
        }
    }
}

impl From<OwnSlotStats> for api::SlotReport {
    fn from(own: OwnSlotStats) -> Self {
        let OwnSlotStats {
            index,
            slot,
            stats,
            not_sent,
            delayed,
        } = own;
        let frames = |count: Count<units::Frame, u32>| Count::new(UNib32(count.get()));
        api::SlotReport {
            // a table has at most 255 items of 255 groups, far fewer in the period of a cycle
            slot: Index::new(index as u16),
            start: Micros::new(UNib32(slot.start.get())),
            sent: frames(stats.sent),
            late: frames(stats.late),
            empty: frames(stats.empty),
            skipped: frames(stats.skipped),
            not_sent: frames(not_sent),
            delayed: frames(delayed),
        }
    }
}
