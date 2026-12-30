//! The shared clock of a node with a schedule.

use core::cell::Cell;

use critical_section::Mutex;
use ww_chorus::time::{BoundedClock, BusClock, Lead, Reading, Steer, TimeSource};
use ww_client_server::held::SharedTime;
use ww_client_server::ww_si::Micros;
use ww_client_server::ww_si::origins::{DeviceMicros, UnixMicros};

use crate::time::Instant;

/// A [BoundedClock] that tasks and the interrupt of the slots share: a `static` of the firmware.
///
/// It is the `clock` of `with_time` by reference, and its [shared_time](Self::shared_time) the one of `with_chorus`. A
/// sync line or a host steers it with [steer_from](Self::steer_from). The local times are those of the server's
/// [Clock](crate::Clock), which the [SlotTimer](super::SlotTimer) and the CAN controller's timestamps have to show too.
pub struct SlotClock(Mutex<Cell<BoundedClock>>);

impl SlotClock {
    /// A clock without the time.
    pub const fn new() -> Self {
        SlotClock(Mutex::new(Cell::new(BoundedClock::new())))
    }

    /// Takes a host's time before the bus's, see [SlewClock::host_first](ww_chorus::time::SlewClock::host_first).
    pub const fn host_first() -> Self {
        SlotClock(Mutex::new(Cell::new(BoundedClock::new().host_first())))
    }

    /// A point of the time of `source`, a sync line or a host: false when a better source keeps it out. The bus's points
    /// come from the server.
    pub fn steer_from(&self, source: TimeSource, steer: Steer) -> bool {
        self.change(|clock| clock.steer_from(source, steer))
    }

    /// The shared time at `now`.
    pub fn shared_time(&self, now: Instant) -> SharedTime {
        match self.get().shared_at(device(now)) {
            Some(shared) => SharedTime::Locked(shared),
            None => SharedTime::Free,
        }
    }

    /// The bus's time at `now` and how far it may be off, `None` without it, see [BoundedClock::read]. The slots go by it.
    pub fn read(&self, now: Instant) -> Option<Reading> {
        self.get().read(device(now))
    }

    fn get(&self) -> BoundedClock {
        critical_section::with(|cs| self.0.borrow(cs).get())
    }

    fn change<R>(&self, f: impl FnOnce(&mut BoundedClock) -> R) -> R {
        critical_section::with(|cs| {
            let cell = self.0.borrow(cs);
            let mut clock = cell.get();
            let result = f(&mut clock);
            cell.set(clock);
            result
        })
    }
}

impl Default for SlotClock {
    fn default() -> Self {
        Self::new()
    }
}

fn device(now: Instant) -> DeviceMicros<u64> {
    DeviceMicros::from_raw(now.as_micros())
}

impl BusClock for &SlotClock {
    const IS_BOUNDED: bool = true;

    fn source(&self, now: DeviceMicros<u64>) -> Option<TimeSource> {
        self.get().source(now)
    }

    fn line_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>> {
        self.get().line_at(local)
    }

    fn steer(&mut self, steer: Steer) {
        self.steer_from(TimeSource::Bus, steer);
    }

    fn lead(&mut self, lead: Option<Lead>) {
        self.change(|clock| clock.lead(lead));
    }

    fn doubt(&mut self, off: Micros<u32>) {
        self.change(|clock| clock.doubt(off));
    }

    fn overhear(&mut self, steer: Steer) {
        self.change(|clock| clock.overhear(steer));
    }
}
