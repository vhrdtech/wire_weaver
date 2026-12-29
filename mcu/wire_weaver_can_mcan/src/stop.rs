//! Stops (TR-52): a frame of the highest priority reaches a function of the firmware in an interrupt of its own,
//! without waiting for the server.
//!
//! [set_filters_with_stop] puts these frames into RX FIFO 1, whose interrupt goes to line 1 of the controller. The
//! firmware gives that interrupt a higher priority than its others. [StopReceiver::on_interrupt] calls the function
//! once per stop, then the frame goes into the [RxQueue](crate::RxQueue), where the server finds it before the others.
//!
//! Dedicated RX buffers can't take the place of the FIFO: they compare the whole identifier, which holds the transfer
//! count.
//!
//! The errata sheets ES0548 Rev 4 (STM32G0B1) and ES0491 Rev 9 (STM32H72x/73x) list nothing about RX FIFOs, filters or
//! interrupt lines. Of their FDCAN items, 2.15.1 and 2.22.1, "Desynchronization under specific condition with edge
//! filtering enabled", concern reception: "the CRC detects that the first bit of the received frame is incorrect", and
//! the sender repeats the frame. The workaround is "Disable edge filtering", and canzone leaves it off.

use core::cell::RefCell;

use canzone::{
    ConfigMode, FdCan, FdCanInstance, FilterAction, Id, InterruptLine, Interrupts,
    NormalOperationMode, RxFifo, RxFifoReceiver, RxFrameHeader,
};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Instant};
use ww_device::can::CanFilter;
use ww_device::ww_link::CanId;

use crate::received::PRIORITY_BITS;
use crate::{Error, received, wakers, write_filters};

/// How long the driver remembers a stop: a frame with the same identifier and the same data is a repeat until then.
///
/// It is longer than a copy on a redundant bus can be late at 125 kbit/s or more. It ends, because a sender that starts
/// again counts from 0 again: better two calls for one stop than none.
pub const REPEAT_WINDOW: Duration = Duration::from_millis(50);

/// Stops remembered at once. When more come within [REPEAT_WINDOW], the repeat of an old one calls the function again.
const REMEMBERED: usize = 4;

/// A frame of the highest priority, as the function of a [StopReceiver] gets it.
#[derive(Copy, Clone, Debug)]
pub struct Stop<'a> {
    /// Who sent it and to whom. Stops to every group may come, also to those the node isn't in: look at `destination`
    /// before acting.
    pub id: CanId,
    /// The data of the frame as it was on the bus. `id.head` tells what it is, and on CAN FD the message heads are in
    /// it.
    pub data: &'a [u8],
    /// The controller it came from first.
    pub instance: FdCanInstance,
}

/// Calls a function of the firmware for each stop, in the interrupt. In a `static`, one per bus; the controllers of
/// redundant buses share one, and the first copy of a stop calls the function.
///
/// 1. In config mode, call [set_filters_with_stop] instead of [set_filters](crate::set_filters).
/// 2. Make the driver with [McanCan::new_with_stop](crate::McanCan::new_with_stop).
/// 3. Call [on_interrupt](Self::on_interrupt) from the vector of line 1, and [on_interrupt](crate::on_interrupt) from
///    the vector of line 0.
/// 4. Give the vector of line 1 a higher interrupt priority than all others, before both are unmasked. On an STM32G0
///    the levels of embassy-stm32 are P0, P4, P8 and P12: P1 to P3 are P0 there, and a stop then waits.
///
/// The function runs in the interrupt: it must not wait, must not panic, and should be short. A critical section
/// anywhere in the firmware delays it.
pub struct StopReceiver {
    on_stop: fn(Stop<'_>),
    /// Of the instances that use it. The H7 has three.
    fifos: Mutex<CriticalSectionRawMutex, RefCell<[Option<RxFifoReceiver>; 3]>>,
    seen: Mutex<CriticalSectionRawMutex, RefCell<Seen>>,
}

impl StopReceiver {
    /// Calls `on_stop` for each stop.
    pub const fn new(on_stop: fn(Stop<'_>)) -> Self {
        Self {
            on_stop,
            fifos: Mutex::new(RefCell::new([const { None }; 3])),
            seen: Mutex::new(RefCell::new(Seen::new())),
        }
    }

    /// Takes the frames of RX FIFO 1 of `can` from now on.
    pub(crate) fn start(&self, can: &mut FdCan<NormalOperationMode>) {
        let instance = can.instance();
        // In one critical section: the interrupt of a frame that waits already comes when the receiver is made.
        self.fifos.lock(|fifos| {
            let fifo = can.rx_fifo_receiver(RxFifo::Fifo1);
            if let Some(place) = fifos.borrow_mut().get_mut(instance as usize) {
                *place = Some(fifo);
            }
        });
    }

    /// Interrupt handler of line 1, instead of [on_interrupt](crate::on_interrupt).
    ///
    /// On the STM32G0 all controllers share the vector (`TIM17_FDCAN_IT1`): with several in use, call it once per
    /// instance. On the STM32H7 every instance has a vector of its own. Give the vectors of one receiver the same
    /// priority.
    pub fn on_interrupt(&self, instance: FdCanInstance) {
        // clears the flag first: a frame that comes after the last look raises it again
        canzone::on_interrupt(instance, InterruptLine::Line1);
        let drained = self.drain(
            instance,
            |data| self.take(instance, data),
            Instant::now,
            |header, data| received::push_stop(instance, header, data),
        );
        if drained.is_err() {
            received::count_lost_stop(instance);
        }
        wakers(instance).rx.wake();
    }

    /// Calls the function for each frame of `take` that is no repeat, then gives the frame to `forward`.
    ///
    /// Repeats go there too: the server drops and counts them as it does without a stop receiver. Ends at an error of
    /// `take`.
    fn drain(
        &self,
        instance: FdCanInstance,
        mut take: impl FnMut(&mut [u8]) -> Taken,
        now: impl Fn() -> Instant,
        mut forward: impl FnMut(&RxFrameHeader, &[u8]),
    ) -> Result<(), canzone::Error> {
        let mut data = [0; received::DATA_LEN_MAX];
        for _ in 0..received::FIFO_LEN_MAX {
            let Some((header, len)) = take(&mut data)? else {
                break;
            };
            // remote frames carry no data and are skipped
            if header.rtr {
                continue;
            }
            let data = data.get(..len).unwrap_or(&[]);
            self.on_frame(instance, &header, data, now());
            forward(&header, data);
        }
        Ok(())
    }

    fn take(&self, instance: FdCanInstance, data: &mut [u8]) -> Taken {
        self.fifos.lock(|fifos| {
            let mut fifos = fifos.borrow_mut();
            match fifos.get_mut(instance as usize) {
                Some(Some(fifo)) => fifo.try_receive(data),
                Some(None) | None => Ok(None),
            }
        })
    }

    /// Calls the function, unless the frame is a repeat or none of the bus link.
    fn on_frame(&self, instance: FdCanInstance, header: &RxFrameHeader, data: &[u8], now: Instant) {
        let Id::Extended(raw) = header.id else {
            return;
        };
        let raw = raw.as_raw();
        let Some(id) = CanId::from_raw(raw) else {
            return;
        };
        let is_repeat = self
            .seen
            .lock(|seen| seen.borrow_mut().is_repeat(raw, data, now));
        if !is_repeat {
            // outside of every critical section
            (self.on_stop)(Stop { id, data, instance });
        }
    }
}

/// A frame of the FIFO and how many bytes of data it has, `None` when the FIFO is empty.
type Taken = Result<Option<(RxFrameHeader, usize)>, canzone::Error>;

/// The last stops.
struct Seen {
    frames: [Option<SeenFrame>; REMEMBERED],
    /// The place of the next one.
    next: usize,
}

struct SeenFrame {
    id: u32,
    sum: u32,
    at: Instant,
}

impl Seen {
    const fn new() -> Self {
        Self {
            frames: [const { None }; REMEMBERED],
            next: 0,
        }
    }

    /// Whether the frame came within [REPEAT_WINDOW] before. Remembers it when not.
    fn is_repeat(&mut self, id: u32, data: &[u8], now: Instant) -> bool {
        let sum = sum(data);
        let is_repeat = self.frames.iter().flatten().any(|seen| {
            seen.id == id
                && seen.sum == sum
                && now.saturating_duration_since(seen.at) <= REPEAT_WINDOW
        });
        if !is_repeat {
            if let Some(place) = self.frames.get_mut(self.next) {
                *place = Some(SeenFrame { id, sum, at: now });
            }
            self.next = (self.next + 1) % REMEMBERED;
        }
        is_repeat
    }
}

/// FNV-1a: tells apart two frames of nodes that share a node id by mistake.
fn sum(data: &[u8]) -> u32 {
    data.iter().fold(0x811C_9DC5, |sum, byte| {
        (sum ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    })
}

/// [set_filters](crate::set_filters) for a node with a [StopReceiver]: stops go into RX FIFO 1.
///
/// Of the frames that `filters` accept, those of the highest priority go there and the others into RX FIFO 0. The
/// interrupt of RX FIFO 1 goes to line 1, all others go to line 0.
///
/// The filters take their elements, of the 8 on the G0 or of those in the message RAM layout on the H7, and the stops one
/// more for each. Filters for groups and for all share one, which also takes the stops to other groups: a G0 has room for
/// `CanFilters::<6>`, the node, all and 4 groups.
///
/// The layout of an H7 also needs an RX FIFO 1 with the data size of the bus: without one, `into_normal` fails with
/// `canzone::Error::RxFifoWatermarkOutOfRange`.
///
/// Call it again in [McanCan::reconfigure](crate::McanCan::reconfigure) for another node id. After
/// [set_filters](crate::set_filters) the function is not called any more, and stops go to the server alone.
pub fn set_filters_with_stop(
    can: &mut FdCan<ConfigMode>,
    filters: &[CanFilter],
) -> Result<(), Error> {
    write_filters(can, with_stops(filters))?;
    // Its interrupt stays off. A FIFO 1 without elements would lose every stop, and leaving config mode refuses a level
    // above the number of elements.
    #[cfg(feature = "h7")]
    can.set_rx_fifo_config(
        RxFifo::Fifo1,
        canzone::RxFifoConfig::default().with_watermark(core::num::NonZeroU8::MIN),
    );
    can.select_interrupt_line_1(Interrupts::rx_fifo_new_message(RxFifo::Fifo1));
    Ok(())
}

/// The stops first: the first filter that matches decides.
fn with_stops(filters: &[CanFilter]) -> impl Iterator<Item = (CanFilter, FilterAction)> + '_ {
    let to_many = |filter: &&CanFilter| is_multicast(**filter) && stops_of(**filter).is_some();
    let is_shared = filters.iter().filter(to_many).nth(1).is_some();
    let own = (filters.iter()).filter(move |filter| !(is_shared && is_multicast(**filter)));
    let shared = is_shared.then_some(&CanFilter::MULTICAST);
    let stops = own.chain(shared).filter_map(|filter| stops_of(*filter));
    let stops = stops.map(|filter| (filter, FilterAction::StoreInFifo1));
    let all = filters.iter();
    stops.chain(all.map(|filter| (*filter, FilterAction::StoreInFifo0)))
}

/// `filter` takes only frames that [CanFilter::MULTICAST] takes too.
const fn is_multicast(filter: CanFilter) -> bool {
    let wide = CanFilter::MULTICAST;
    filter.mask & wide.mask == wide.mask && wide.accepts(filter.id)
}

/// The frames of `filter` with the highest priority, `None` when it takes only others.
const fn stops_of(filter: CanFilter) -> Option<CanFilter> {
    if filter.id & filter.mask & PRIORITY_BITS != 0 {
        return None;
    }
    Some(CanFilter {
        id: filter.id & !PRIORITY_BITS,
        mask: filter.mask | PRIORITY_BITS,
    })
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use canzone::pac::message_ram::FrameFormat;
    use canzone::{ExtendedId, StandardId};
    use std::vec::Vec;
    use ww_device::Priority;
    use ww_device::can::CanFilters;
    use ww_device::ww_link::can::{ALL, CanNodeId, FIRST_GROUP};

    const OWN: u8 = 16;
    const SENDER: u8 = 63;
    const ONE: FdCanInstance = FdCanInstance::FdCan1;
    const TWO: FdCanInstance = FdCanInstance::FdCan2;

    std::thread_local! {
        /// The calls of `log`, which is a plain function. Each test has a thread of its own.
        static CALLS: RefCell<Vec<(CanId, Vec<u8>, FdCanInstance)>> = const { RefCell::new(Vec::new()) };
    }

    fn log(stop: Stop<'_>) {
        CALLS.with_borrow_mut(|calls| calls.push((stop.id, stop.data.to_vec(), stop.instance)));
    }

    fn calls() -> Vec<(CanId, Vec<u8>, FdCanInstance)> {
        CALLS.take()
    }

    fn id(level: u8, destination: u8, count: u8) -> CanId {
        CanId {
            priority: Priority::new(level).unwrap(),
            head: Default::default(),
            packed: false,
            destination,
            source: SENDER,
            count,
        }
    }

    fn header(id: Id) -> RxFrameHeader {
        RxFrameHeader {
            id,
            rtr: false,
            frame_format: FrameFormat::Classic,
            bit_rate_switching: false,
            error_passive: false,
            len: 8,
            truncated: false,
            timestamp: 0,
            filter_index: None,
        }
    }

    fn stop(count: u8) -> RxFrameHeader {
        let raw = id(7, OWN, count).to_raw();
        header(Id::Extended(ExtendedId::new(raw).unwrap()))
    }

    fn at(ms: u64) -> Instant {
        Instant::from_millis(ms)
    }

    /// Where the controller puts a frame: the first filter that matches decides, others are rejected.
    fn action(
        mut filters: impl Iterator<Item = (CanFilter, FilterAction)>,
        id: CanId,
    ) -> Option<FilterAction> {
        let found = filters.find(|(filter, _)| filter.accepts(id.to_raw()));
        found.map(|(_, action)| action)
    }

    #[test]
    fn only_the_highest_priority_goes_to_the_stops() {
        let own = CanNodeId::new(OWN).unwrap();
        let filters = [CanFilter::to_node(own), CanFilter::MULTICAST];
        for level in 0..=7 {
            for destination in [OWN, FIRST_GROUP, ALL, OWN + 1] {
                for count in [0, 63] {
                    let id = id(level, destination, count);
                    let is_taken = filters.iter().any(|filter| filter.accepts(id.to_raw()));
                    assert_eq!(is_taken, destination != OWN + 1);
                    let expected = is_taken.then_some(if level == 7 {
                        FilterAction::StoreInFifo1
                    } else {
                        FilterAction::StoreInFifo0
                    });
                    assert_eq!(action(with_stops(&filters), id), expected, "{id:?}");
                }
            }
        }
        assert_eq!(with_stops(&filters).count(), 4, "of the 8 of a G0");
    }

    #[test]
    fn the_filters_of_four_groups_fit_a_g0_with_their_stops() {
        let own = CanNodeId::new(OWN).unwrap();
        let filters = CanFilters::<6>::of_node(Some(own), [0, 1, 2, 3]);
        let filters = filters.as_slice();
        assert_eq!(filters.len(), 6);
        assert_eq!(with_stops(filters).count(), 8);
        for destination in [OWN, FIRST_GROUP, FIRST_GROUP + 3, ALL] {
            let stop = action(with_stops(filters), id(7, destination, 0));
            assert_eq!(stop, Some(FilterAction::StoreInFifo1));
            let other = action(with_stops(filters), id(6, destination, 0));
            assert_eq!(other, Some(FilterAction::StoreInFifo0));
        }
        // a stop to another group comes too, its other frames don't
        let foreign = FIRST_GROUP + 4;
        let stop = action(with_stops(filters), id(7, foreign, 0));
        assert_eq!(stop, Some(FilterAction::StoreInFifo1));
        assert_eq!(action(with_stops(filters), id(6, foreign, 0)), None);
        assert_eq!(action(with_stops(filters), id(7, OWN + 1, 0)), None);
    }

    #[test]
    fn a_filter_for_another_priority_takes_no_stops() {
        let level_6 = CanFilter {
            id: 1 << 26,
            mask: PRIORITY_BITS,
        };
        assert_eq!(stops_of(level_6), None);
        assert_eq!(action(with_stops(&[level_6]), id(7, OWN, 0)), None);
        let urgent = CanFilter {
            id: 0,
            mask: 1 << 28,
        };
        let found = action(with_stops(&[urgent]), id(7, OWN, 0));
        assert_eq!(found, Some(FilterAction::StoreInFifo1));
    }

    #[test]
    fn the_function_gets_the_identifier_and_the_data() {
        let receiver = StopReceiver::new(log);
        receiver.on_frame(ONE, &stop(5), &[1, 2, 3], at(0));
        assert_eq!(calls(), [(id(7, OWN, 5), [1, 2, 3].to_vec(), ONE)]);
    }

    #[test]
    fn a_repeat_does_not_call_the_function_again() {
        let receiver = StopReceiver::new(log);
        for ms in [0, 0, 1, 50] {
            receiver.on_frame(ONE, &stop(5), &[1], at(ms));
        }
        assert_eq!(calls().len(), 1);
        // the next stop with the same data
        receiver.on_frame(ONE, &stop(6), &[1], at(50));
        assert_eq!(calls().len(), 1);
    }

    /// Each bus brings the copy at another time, and any of them can be the first.
    #[test]
    fn the_first_copy_of_several_buses_calls_the_function() {
        let receiver = StopReceiver::new(log);
        for (count, buses) in [[ONE, TWO], [TWO, ONE]].into_iter().enumerate() {
            let header = stop(count as u8);
            for (ms, bus) in buses.into_iter().enumerate() {
                receiver.on_frame(bus, &header, &[7], at(ms as u64));
            }
            let calls = calls();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].2, buses[0]);
        }
    }

    /// A sender that starts again sends count 0 again, and so does one after 64 stops.
    #[test]
    fn a_later_stop_with_the_same_count_is_a_new_one() {
        let receiver = StopReceiver::new(log);
        receiver.on_frame(ONE, &stop(0), &[1], at(0));
        receiver.on_frame(ONE, &stop(0), &[1], at(51));
        assert_eq!(calls().len(), 2);
    }

    #[test]
    fn other_data_with_the_same_identifier_is_another_stop() {
        let receiver = StopReceiver::new(log);
        for data in [&[1][..], &[2], &[1, 0], &[]] {
            receiver.on_frame(ONE, &stop(0), data, at(0));
        }
        assert_eq!(calls().len(), 4);
    }

    #[test]
    fn a_stop_that_is_forgotten_calls_the_function_again() {
        let receiver = StopReceiver::new(log);
        let stops = REMEMBERED as u8;
        for count in 0..=stops {
            receiver.on_frame(ONE, &stop(count), &[], at(0));
        }
        assert_eq!(calls().len(), REMEMBERED + 1);
        receiver.on_frame(ONE, &stop(stops), &[], at(1));
        assert_eq!(calls().len(), 0, "the newest is remembered");
        receiver.on_frame(ONE, &stop(0), &[], at(1));
        assert_eq!(calls().len(), 1, "the oldest is not");
    }

    #[test]
    fn frames_of_other_protocols_call_nothing() {
        let receiver = StopReceiver::new(log);
        // bit 23 clear, as a Cyphal node sends it
        let foreign = Id::Extended(ExtendedId::new(0).unwrap());
        receiver.on_frame(ONE, &header(foreign), &[1], at(0));
        let standard = Id::Standard(StandardId::new(0).unwrap());
        receiver.on_frame(ONE, &header(standard), &[1], at(0));
        assert_eq!(calls().len(), 0);
    }

    /// The server gets every frame, the repeats too, each one after the function ran for it.
    #[test]
    fn every_frame_goes_on_to_the_server() {
        let receiver = StopReceiver::new(log);
        let remote = RxFrameHeader {
            rtr: true,
            ..stop(9)
        };
        let mut fifo = [stop(1), remote, stop(1), stop(2)].into_iter();
        let take = |data: &mut [u8]| {
            data[..2].copy_from_slice(&[7, 8]);
            Ok(fifo.next().map(|header| (header, 2)))
        };
        let mut forwarded = Vec::new();
        let forward = |header: &RxFrameHeader, data: &[u8]| {
            let Id::Extended(raw) = header.id else {
                panic!("an identifier of 11 bits");
            };
            let count = CanId::from_raw(raw.as_raw()).unwrap().count;
            let called = CALLS.with_borrow(|calls| calls.len());
            forwarded.push((count, data.to_vec(), called));
        };
        let drained = receiver.drain(ONE, take, || at(0), forward);
        assert!(drained.is_ok());
        let data = || [7, 8].to_vec();
        assert_eq!(forwarded, [(1, data(), 1), (1, data(), 1), (2, data(), 2)]);
    }

    #[test]
    fn the_interrupt_ends_also_when_the_bus_is_full_of_stops() {
        let receiver = StopReceiver::new(log);
        let mut forwarded = 0;
        let endless = |_: &mut [u8]| Ok(Some((stop(0), 0)));
        let drained = receiver.drain(ONE, endless, || at(0), |_, _| forwarded += 1);
        assert!(drained.is_ok());
        assert_eq!(forwarded, received::FIFO_LEN_MAX);
        assert_eq!(calls().len(), 1);
    }

    #[test]
    fn an_error_of_the_fifo_ends_the_interrupt() {
        let receiver = StopReceiver::new(log);
        let error = Err(canzone::Error::BufferTooSmall);
        let mut frames = [Ok(Some((stop(0), 0))), error].into_iter();
        let take = |_: &mut [u8]| frames.next().expect("no read after the error");
        let drained = receiver.drain(ONE, take, || at(0), |_, _| {});
        assert!(drained.is_err());
        assert_eq!(calls().len(), 1);
    }
}
