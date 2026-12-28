//! The frame of a slot starts by a timer and DMA (TR-55): [McanSlotDma].

#[cfg(feature = "slot-dma")]
pub use hardware::{McanSlotDma, SlotDmaChannel, SlotDmaWords};

use ww_device::Instant;

use crate::slot_timer::{WAIT_MAX_US, compare_value};

/// The compare value for a start at `at`, when the counter reads `counter` at `now`. `None` when `at` is too close, over, or
/// so far away that the counter matches earlier.
fn start_count(now: Instant, counter: u16, at: Instant) -> Option<u16> {
    let left = at.as_micros().saturating_sub(now.as_micros());
    if left > WAIT_MAX_US.into() {
        return None;
    }
    compare_value(now, counter, at)
}

/// The DMAMUX1 input of a compare channel of TIM3, counted from 0.
///
/// RM0444, "DMAMUX: assignment of multiplexer inputs to resources", has TIM3_CH1 to TIM3_CH4 at 32 to 35. RM0468,
/// "DMAMUX1: assignment of multiplexer inputs to resources", has them at 23 to 26.
const fn request_input(channel: usize) -> u8 {
    const FIRST: u8 = if cfg!(feature = "h7") { 23 } else { 32 };
    assert!(channel < 4, "TIM3 has 4 channels");
    FIRST + channel as u8
}

/// Whether DMA1 reaches the memory at `address`. The ITCM and the DTCM of the STM32H7 are behind the CPU, where only the
/// MDMA gets to. On the STM32G0 it reaches all RAM.
fn is_reached(address: usize) -> bool {
    /// 128 KB from here on, and nothing of another kind up to `AFTER_DTCM`
    const DTCM: usize = 0x2000_0000;
    const AFTER_DTCM: usize = 0x2002_0000;
    const AFTER_ITCM: usize = 0x0004_0000;
    if cfg!(feature = "h7") {
        address >= AFTER_ITCM && !(DTCM..AFTER_DTCM).contains(&address)
    } else {
        true
    }
}

#[cfg(feature = "slot-dma")]
mod hardware {
    use core::sync::atomic::{AtomicU32, Ordering};

    use embassy_stm32::pac::{DMAMUX1, TIM3};
    use embassy_stm32::timer::Channel;
    use embassy_stm32::{Peri, PeripheralType, peripherals};
    use ww_device::Instant;

    use super::{channel, is_reached, request_input, start_count};
    use crate::{Counter, McanSlotTimer};

    /// The elements of the longest TX FIFO.
    const ELEMENTS: usize = 32;

    /// What the DMA writes: the request of each element of a TX FIFO, 128 bytes. One `static` of the firmware is enough for
    /// all controllers.
    ///
    /// **It has to be in memory that DMA1 reaches.** That is all RAM of the STM32G0. On the STM32H7 it is the AXI SRAM and
    /// the SRAMs, not the DTCM at `0x2000_0000`, where a firmware may have its `RAM` region: then put this `static` into
    /// another one with `link_section`. [McanSlotTimer::slot_dma] checks the address.
    ///
    /// It is written by [McanSlotTimer::slot_dma] only, so the section needs no initial values. With the data cache of the
    /// STM32H7, call that function before the cache is turned on, or put the `static` into memory that isn't cached.
    pub struct SlotDmaWords([AtomicU32; ELEMENTS]);

    impl SlotDmaWords {
        /// To be filled by [McanSlotTimer::slot_dma].
        pub const fn new() -> Self {
            SlotDmaWords([const { AtomicU32::new(0) }; ELEMENTS])
        }

        fn fill(&self) {
            for (element, word) in self.0.iter().enumerate() {
                word.store(1 << element, Ordering::SeqCst);
            }
        }

        /// The address of the word with the one bit of `request`.
        fn address_of(&self, request: u32) -> Option<u32> {
            let word = self.0.get(request.trailing_zeros() as usize)?;
            Some(word.as_ptr() as u32)
        }
    }

    impl Default for SlotDmaWords {
        fn default() -> Self {
            Self::new()
        }
    }

    mod sealed {
        pub trait Channel {
            /// Of DMA1 and of DMAMUX1, from 0 on.
            const INDEX: usize;
        }
    }

    /// A channel of DMA1. The STM32G0B1 has `DMA1_CH1` to `DMA1_CH7`, the STM32H725 `DMA1_CH0` to `DMA1_CH7`.
    pub trait SlotDmaChannel: sealed::Channel + PeripheralType {}

    macro_rules! channels {
        ($($name:ident = $index:literal),+ $(,)?) => {
            $(
                impl sealed::Channel for peripherals::$name {
                    const INDEX: usize = $index;
                }
                impl SlotDmaChannel for peripherals::$name {}
            )+
        };
    }

    #[cfg(not(feature = "h7"))]
    channels!(
        DMA1_CH1 = 0,
        DMA1_CH2 = 1,
        DMA1_CH3 = 2,
        DMA1_CH4 = 3,
        DMA1_CH5 = 4,
        DMA1_CH6 = 5,
        DMA1_CH7 = 6,
    );
    #[cfg(feature = "h7")]
    channels!(
        DMA1_CH0 = 0,
        DMA1_CH1 = 1,
        DMA1_CH2 = 2,
        DMA1_CH3 = 3,
        DMA1_CH4 = 4,
        DMA1_CH5 = 5,
        DMA1_CH6 = 6,
        DMA1_CH7 = 7,
    );

    /// Starts the frames of slots of one controller: a compare channel of TIM3, whose match has a channel of DMA1 write the
    /// request of the frame. From [McanSlotTimer::slot_dma], for `McanCan::with_slot_dma`.
    pub struct McanSlotDma {
        /// Of TIM3, from 0 on
        timer_channel: usize,
        dma_channel: usize,
        words: &'static SlotDmaWords,
        clock: Counter,
    }

    impl McanSlotTimer<'_, peripherals::TIM3> {
        /// Takes `channel` of this timer and `dma` for the frames of one controller. Each needs its own two, beside the
        /// channel of the interrupt. Nothing else may use the DMA channel, and embassy-stm32 has to be initialised, which
        /// turns the clock of DMA1 on.
        ///
        /// Keep the timer: when it is dropped it stops, and the interrupt that starts the frames instead does too.
        ///
        /// # Panics
        ///
        /// - `channel` is that of the interrupt, or was taken before.
        /// - `words` is in memory that DMA1 doesn't reach, such as the DTCM of the STM32H7.
        pub fn slot_dma<C: SlotDmaChannel>(
            &mut self,
            channel: Channel,
            _dma: Peri<'static, C>,
            words: &'static SlotDmaWords,
        ) -> McanSlotDma {
            let address = words.0.as_ptr() as usize;
            assert!(is_reached(address), "DMA1 can't read SlotDmaWords there");
            words.fill();
            let mut dma = McanSlotDma {
                timer_channel: channel.index(),
                dma_channel: C::INDEX,
                words,
                clock: self.take_channel(channel),
            };
            dma.stop();
            dma
        }
    }

    impl McanSlotDma {
        /// Has the DMA write `request` into `register` at `at`. False when that is too close, over or too far away: then it
        /// writes nothing. Call it in a critical section, as the other functions.
        pub(crate) fn arm(&mut self, register: *mut u32, request: u32, at: Instant) -> bool {
            self.stop();
            let (now, counter) = (self.clock)();
            let Some(count) = start_count(now, counter, at) else {
                return false;
            };
            let Some(word) = self.words.address_of(request) else {
                return false;
            };
            TIM3.ccr(self.timer_channel)
                .write(|value| value.set_ccr(count));
            // Without synchronization (SE = 0). ES0548 Rev 4, 2.5.4 and ES0491 Rev 9, 2.6.4 "Wrong input DMA request
            // routed upon specific DMAMUX_CxCR register write coinciding with synchronization event" needs it.
            DMAMUX1
                .ccr(self.dma_channel)
                .write(|mux| mux.set_dmareq_id(request_input(self.timer_channel)));
            channel::start(self.dma_channel, register as u32, word);
            // The flag first: with one that is left from another match, the request comes at once.
            TIM3.sr().write(|flags| {
                // zeros clear, ones leave a flag as it is
                flags.0 = !0;
                flags.set_ccif(self.timer_channel, false);
            });
            TIM3.dier()
                .modify(|enabled| enabled.set_ccde(self.timer_channel, true));
            // The match may have come before the flag was cleared, and the next one is 65 ms away.
            let (now, _) = (self.clock)();
            now < at || self.stop()
        }

        /// Whether the DMA has written since [Self::arm] said true.
        pub(crate) fn has_written(&self) -> bool {
            channel::has_written(self.dma_channel)
        }

        /// The DMA writes nothing after this call. Whether it had written before.
        pub(crate) fn stop(&mut self) -> bool {
            TIM3.dier()
                .modify(|enabled| enabled.set_ccde(self.timer_channel, false));
            channel::stop(self.dma_channel);
            self.has_written()
        }
    }
}

/// A channel of DMA1 that writes one word into a register.
#[cfg(all(feature = "slot-dma", not(feature = "h7")))]
mod channel {
    use embassy_stm32::pac::DMA1;

    /// PL = 3 (the highest priority), MSIZE and PSIZE = 32 bit, DIR = from memory, EN.
    const ONE_WORD: u32 = 0x3000 | 0x0800 | 0x0200 | 0x10 | 1;

    pub(super) fn start(channel: usize, register: u32, word: u32) {
        let channel = DMA1.ch(channel);
        channel.par().write_value(register);
        channel.mar().write_value(word);
        channel.ndtr().write(|count| count.set_ndt(1));
        channel.cr().write(|control| control.0 = ONE_WORD);
    }

    /// ES0548 Rev 4, 2.4.1 "DMA disable failure and error flag omission upon simultaneous transfer error and global flag
    /// clear": "Do not clear GIFx flags when the channel is active. Instead, use HTIFx, TCIFx, and TEIFx specific event
    /// flags and their corresponding clear bits." So these three are cleared, once the channel is off.
    pub(super) fn stop(channel: usize) {
        const FLAGS: u32 = 0b1110;
        DMA1.ch(channel).cr().write(|control| control.0 = 0);
        DMA1.ifcr().write(|clear| clear.0 = FLAGS << (4 * channel));
    }

    pub(super) fn has_written(channel: usize) -> bool {
        DMA1.ch(channel).ndtr().read().ndt() == 0
    }
}

/// A stream of DMA1 that writes one word into a register.
#[cfg(all(feature = "slot-dma", feature = "h7"))]
mod channel {
    use embassy_stm32::pac::DMA1;

    /// PL = 3 (the highest priority), MSIZE and PSIZE = 32 bit, DIR = from memory, EN.
    const ONE_WORD: u32 = 0x3_0000 | 0x4000 | 0x1000 | 0x40 | 1;

    /// How often [stop] looks whether a stream is off. It is so when a word on its way was written, which takes a few cycles
    /// of the bus.
    const LOOKS_MAX: usize = 1000;

    pub(super) fn start(stream: usize, register: u32, word: u32) {
        let stream = DMA1.st(stream);
        stream.par().write_value(register);
        stream.m0ar().write_value(word);
        stream.ndtr().write(|count| count.set_ndt(1));
        stream.cr().write(|control| control.0 = ONE_WORD);
    }

    pub(super) fn stop(stream: usize) {
        const FLAGS: u32 = 0x3D;
        /// Of the flags of 4 streams in one register
        const SHIFTS: [u32; 4] = [0, 6, 16, 22];
        let control = DMA1.st(stream).cr();
        control.write(|control| control.0 = 0);
        // one that stays on could write into the controller later
        let is_off = (0..LOOKS_MAX).any(|_| !control.read().en());
        assert!(is_off, "a stream without a request ends at once");
        DMA1.ifcr(stream / 4)
            .write(|clear| clear.0 = FLAGS << SHIFTS[stream % 4]);
    }

    pub(super) fn has_written(stream: usize) -> bool {
        DMA1.st(stream).ndtr().read().ndt() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Instant = Instant::from_micros(1_000_000);

    const fn after(micros: u64) -> Instant {
        Instant::from_micros(NOW.as_micros() + micros)
    }

    #[test]
    fn a_start_that_the_counter_reaches_only_later_is_refused() {
        assert_eq!(start_count(NOW, 65_500, after(100)), Some(64), "wrapped");
        assert_eq!(start_count(NOW, 500, NOW), None, "over");
        assert_eq!(start_count(NOW, 500, after(2)), None, "too close");
        let longest = u64::from(WAIT_MAX_US);
        assert_eq!(start_count(NOW, 0, after(longest)), Some(longest as u16));
        assert_eq!(start_count(NOW, 0, after(longest + 1)), None, "too early");
    }

    #[test]
    fn the_inputs_are_those_of_the_manuals() {
        let inputs = [0, 1, 2, 3].map(request_input);
        let expected = if cfg!(feature = "h7") {
            [23, 24, 25, 26]
        } else {
            [32, 33, 34, 35]
        };
        assert_eq!(inputs, expected);
    }

    #[test]
    fn the_memory_of_the_cpu_is_out_of_reach() {
        let is_h7 = cfg!(feature = "h7");
        for address in [0, 0x2000_0000, 0x2001_FFFF] {
            assert_eq!(is_reached(address), !is_h7, "{address:#x}");
        }
        for address in [0x2400_0000, 0x3000_0000, 0x2002_0000] {
            assert!(is_reached(address), "{address:#x}");
        }
    }
}
