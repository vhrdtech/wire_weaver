//! A node without the feature `time-limits` takes the time of every leader: none of this is in its firmware.

use ww_chorus_api::{NodeId, TimeQuality};
use ww_clock_fit::Fit;
use ww_si::origins::DeviceMicros;

pub(super) struct Limits;

impl Limits {
    pub(super) const fn new() -> Self {
        Limits
    }

    pub(super) const fn may_lead(&mut self, _now: DeviceMicros<u64>, _from: NodeId) -> bool {
        true
    }

    pub(super) const fn heard_after(
        &mut self,
        _now: DeviceMicros<u64>,
        _silence: Option<u64>,
        _is_another: bool,
        _before: TimeQuality,
        _quality: TimeQuality,
    ) {
    }

    pub(super) const fn refuses(&mut self, _shared: u64, _local: u64) -> bool {
        false
    }

    pub(super) const fn took(&mut self, _line: &Fit, _local: u64, _is_settled: bool) {}

    pub(super) const fn is_refusing(&self) -> bool {
        false
    }
}
