//! The timer of a schedule's slots (CBUS-23): a channel of a general purpose timer of the STM32, [McanSlotTimer].

#[cfg(feature = "slot-interrupt")]
pub use hardware::McanSlotTimer;

use ww_device::Instant;

/// The longest wait of the 16-bit counter at 1 MHz: less than half of its 65.5 ms, so that it is never passed twice.
pub(crate) const WAIT_MAX_US: u32 = 30_000;

/// With less left than this, the interrupt is raised by software: the counter may pass the compare value before it is
/// written. Up to 2 µs early do no harm to a `SlotInterrupt`.
///
/// This also keeps out of ES0548 Rev 4, 2.8.2 (STM32G0B1) and ES0491 Rev 9, 2.14.2 (STM32H72x/73x), "Consecutive compare
/// event missed in specific conditions": "if such matches occur in two consecutive counter clock cycles (as consequence
/// of the CCR value change between the two cycles), the second compare event is missed". A new compare value is more
/// than 2 counter cycles away from the old match.
const SOON_US: u64 = 2;

/// The compare value for a wake-up at `at`, when the counter reads `counter` at `now`. `None` when that is now or over.
pub(crate) fn compare_value(now: Instant, counter: u16, at: Instant) -> Option<u16> {
    let left = at.as_micros().saturating_sub(now.as_micros());
    if left <= SOON_US {
        return None;
    }
    let wait = left.min(WAIT_MAX_US.into()) as u16; // at most `WAIT_MAX_US`
    Some(counter.wrapping_add(wait))
}

/// Whether `clock` reads the clock that `micros` reads: it is between one look at that and the next.
#[cfg(any(test, feature = "slot-interrupt"))]
fn is_clock_of(micros: impl Fn() -> u64, clock: impl FnOnce() -> (Instant, u16)) -> bool {
    let before = micros();
    let (now, _) = clock();
    (before..=micros()).contains(&now.as_micros())
}

#[cfg(feature = "slot-interrupt")]
mod hardware {
    use embassy_stm32::Peri;
    use embassy_stm32::time::Hertz;
    use embassy_stm32::timer::low_level::Timer;
    use embassy_stm32::timer::{Channel, GeneralInstance4Channel};
    use ww_device::Instant;
    use ww_device::can::schedule::SlotTimer;
    use ww_si::Micros;

    use super::{WAIT_MAX_US, compare_value, is_clock_of};
    use crate::Counter;

    /// The [SlotTimer] of a schedule: one channel of a general purpose timer that counts microseconds.
    ///
    /// Take TIM3, on the STM32G0B1 and on the STM32H725. The same counter then gives the CAN controller its timestamps
    /// ([McanCan::with_timestamps](crate::McanCan::with_timestamps)), so one timer does both. The other channels stay free
    /// for other uses that take the counter as it is, such as `slot_dma`, and embassy's time driver needs another timer.
    ///
    /// # Setup
    ///
    /// 1. Make it with [new](Self::new), which starts the counter, and keep it: when it is dropped, the timer stops.
    /// 2. Give it to `Schedule::interrupt` and put the `SlotInterrupt` where the vector finds it.
    /// 3. Call `SlotInterrupt::on_interrupt` once from the start code, and from the timer's vector: `TIM3_TIM4` on the
    ///    STM32G0B1, which TIM4 shares, `TIM3` on the STM32H725. It clears the channel's flag.
    /// 4. Set the priorities, then unmask the vector.
    ///
    /// # Interrupt priority
    ///
    /// | Interrupt | Priority | Why |
    /// |---|---|---|
    /// | Line 1 of the FDCAN with a `StopReceiver` | The highest | A stop waits for nothing |
    /// | This timer | The next one | A slot goes out late by as long as another interrupt keeps it |
    /// | An executor for the task that sets a slot's value | Between the timer and line 0 | On a full bus, line 0 can run for over 1 ms without a break |
    /// | Line 0 of the FDCAN | The same or lower | It copies received frames, for as long as some wait |
    /// | embassy's time driver and all others | Lower | They only wake tasks |
    ///
    /// The Cortex-M0+ of the G0 has 4 priorities. embassy-stm32 numbers 16 of them on every chip, and the G0 looks at the
    /// upper two bits only: use P0, P4, P8 and P12. P1, P2 and P3 are the same as P0 there. On the G0 `TIM16_FDCAN_IT0` is line 0
    /// and `TIM17_FDCAN_IT1` is line 1, of both controllers. At one priority the interrupts don't interrupt each other,
    /// and a slot waits until the CAN handler returns.
    ///
    /// A task that waits with `Slot::before` for the time to set its value needs that executor, embassy's
    /// `InterruptExecutor` on an unused vector. In an executor below line 0 it comes too late on a full bus, and the slot
    /// stays empty. A G0 has no priority left for it: there it takes that of the time driver.
    ///
    /// The steps of the schedule run in a critical section each, as does every access of the driver to its controller.
    /// None of the driver's sections copies more than one frame, so a stop comes in between two of them. A critical
    /// section anywhere in the firmware delays all of these interrupts, whatever their priority: keep them shorter than
    /// the guard time between slots.
    pub struct McanSlotTimer<'d, T: GeneralInstance4Channel> {
        timer: Timer<'d, T>,
        channel: Channel,
        clock: Counter,
        /// Those that start frames, a bit for each
        #[cfg(feature = "slot-dma")]
        dma_channels: u8,
    }

    impl<'d, T: GeneralInstance4Channel> McanSlotTimer<'d, T> {
        /// Starts `timer` at 1 MHz over 16 bits, and enables the interrupt of `channel`.
        ///
        /// `clock` reads the server's clock and the counter of `timer` together, in one critical section: the function
        /// that [McanCan::with_timestamps](crate::McanCan::with_timestamps) takes.
        ///
        /// The server's clock has to count microseconds. A slot starts up to one step of it early or late, and is
        /// counted as late by the same clock. That of embassy-time does with its feature `tick-hz-1_000_000`; at 32 768
        /// Hz a step is 30.5 µs, almost the whole [LATE_START](ww_device::can::schedule::LATE_START).
        ///
        /// # Panics
        ///
        /// - The clock of the timer isn't a multiple of 1 MHz up to 65 536 MHz.
        /// - `clock` reads embassy-time, and that has fewer than 1 000 000 ticks per second.
        pub fn new(timer: Peri<'d, T>, channel: Channel, clock: fn() -> (Instant, u16)) -> Self {
            let mut timer = Timer::new(timer);
            let tick = Hertz::mhz(1);
            assert!(
                timer.get_clock_frequency().0.is_multiple_of(tick.0),
                "whole microseconds"
            );
            let embassy_micros = || embassy_time::Instant::now().as_micros();
            assert!(
                embassy_time::TICK_HZ >= 1_000_000 || !is_clock_of(embassy_micros, clock),
                "slots need embassy-time's feature tick-hz-1_000_000"
            );
            timer.set_tick_freq(tick);
            timer.set_max_compare_value(u16::MAX.into());
            timer.enable_input_interrupt(channel, true);
            timer.start();
            McanSlotTimer {
                timer,
                channel,
                clock,
                #[cfg(feature = "slot-dma")]
                dma_channels: 0,
            }
        }

        /// Takes another channel, for the start of frames, and gives the clock that goes with the counter.
        ///
        /// # Panics
        ///
        /// The channel is that of the interrupt, or was taken before.
        #[cfg(feature = "slot-dma")]
        pub(crate) fn take_channel(&mut self, channel: Channel) -> Counter {
            assert!(
                channel.index() != self.channel.index(),
                "the interrupt of the slots has this timer channel"
            );
            let bit = 1 << channel.index();
            assert!(
                self.dma_channels & bit == 0,
                "each controller has a timer channel of its own"
            );
            self.dma_channels |= bit;
            self.clock
        }

        /// The other flags stay: writing 1 to them does nothing. A read and a write would lose one that is set in between.
        fn clear_flag(&self) {
            self.timer.regs_gp16().sr().write(|flags| {
                flags.0 = !0;
                flags.set_ccif(self.channel.index(), false);
            });
        }

        /// Raises the interrupt of the channel by software.
        fn raise(&self) {
            let events = self.timer.regs_gp16().egr();
            events.write(|events| events.set_ccg(self.channel.index(), true));
        }
    }

    impl<T: GeneralInstance4Channel> SlotTimer for McanSlotTimer<'_, T> {
        const WAIT_MAX: Micros<u32> = Micros::new(WAIT_MAX_US);

        fn now(&mut self) -> Instant {
            (self.clock)().0
        }

        fn wake_at(&mut self, at: Instant) {
            let (now, counter) = (self.clock)();
            if let Some(value) = compare_value(now, counter, at) {
                self.timer.set_compare_value(self.channel, value.into());
                self.clear_flag();
                // a more urgent interrupt may have come in between, and the match may be over
                let (now, counter) = (self.clock)();
                if compare_value(now, counter, at).is_some() {
                    return;
                }
            } else {
                self.clear_flag();
            }
            self.raise();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Instant = Instant::from_micros(1_000_000);

    fn after(micros: u64) -> Instant {
        Instant::from_micros(NOW.as_micros() + micros)
    }

    #[test]
    fn the_counter_matches_when_the_wait_is_over() {
        assert_eq!(compare_value(NOW, 500, after(100)), Some(600));
        assert_eq!(compare_value(NOW, 65_500, after(100)), Some(64), "wrapped");
    }

    #[test]
    fn a_wake_up_that_is_due_is_raised_at_once() {
        assert_eq!(compare_value(NOW, 500, NOW), None);
        assert_eq!(compare_value(NOW, 500, after(SOON_US)), None, "too close");
        assert_eq!(compare_value(NOW, 500, after(SOON_US + 1)), Some(503));
        assert_eq!(compare_value(after(9), 500, NOW), None, "over");
    }

    #[test]
    fn the_servers_clock_is_known_by_its_time() {
        // each look takes 1 µs
        let time = core::cell::Cell::new(100);
        let micros = || {
            time.set(time.get() + 1);
            time.get()
        };
        let same = || (Instant::from_micros(micros()), 0);
        let another = || (Instant::from_micros(micros() + 5_000), 0);
        assert!(is_clock_of(micros, same));
        assert!(!is_clock_of(micros, another));
        let slow = || 30;
        assert!(
            is_clock_of(slow, || (Instant::from_micros(30), 0)),
            "in one tick"
        );
    }

    #[test]
    fn a_wait_ends_before_the_counter_comes_round() {
        let latest = compare_value(NOW, 0, after(1_000_000));
        assert_eq!(latest, Some(WAIT_MAX_US as u16));
    }
}
