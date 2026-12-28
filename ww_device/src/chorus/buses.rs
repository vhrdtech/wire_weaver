//! The bus's time (CBUS-5) of a node on several redundant CAN buses (TR-49), given to a server with `with_time_on`.

use core::cell::RefCell;
use core::marker::PhantomData;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::RawMutex;
use wire_weaver::shrink_wrap::{BufReader, UNib32};
use ww_chorus::discovery::Source;
use ww_chorus::time::{
    BusClock, NodeTime, SYNC_LEN, SYNC_PRIORITY, SyncsOut, forget_start, is_sync,
};
use ww_chorus::ww_chorus_api::{NodeId, UidHash};
use ww_framer::can::CanFdHead;
use ww_framer::traits::{Head, MessageKind};
use ww_link::Kind;
use ww_link::can::{ALL, CanForm, CanFraming, CanId, CanNodeId};

use super::node::{candidate, micros};
use super::{BusReply, Chorus, Time, TimeMedium, TimeTx, sealed};
use crate::can::redundant::OwnBytes;
use crate::can::{CanRxFrame, TxStamp};
use crate::time::Instant;

/// How many syncs of a bus wait for the server. A copy that comes after the first one waits for the next sync.
const COPIES_MAX: usize = 2;

/// A sync that a bus brought.
#[derive(Copy, Clone)]
struct SyncCopy {
    bus: usize,
    from: CanNodeId,
    stamp: Instant,
    bytes: [u8; SYNC_LEN],
}

struct State<const BUSES: usize> {
    out: Option<SyncsOut<BUSES>>,
    started: [Option<TxStamp>; BUSES],
    copies: [[Option<SyncCopy>; COPIES_MAX]; BUSES],
    /// Another node sent something there since the server looked last
    is_heard: [bool; BUSES],
}

/// What each of a node's redundant CAN buses tells of the bus's time, in a `static` of the firmware.
///
/// The frame of one sync starts at another time on each bus, so its copies differ: each tells when the sync before it
/// started on its own bus. The [RedundantCan](crate::can::redundant::RedundantCan) gets this with `with_own_bytes`, puts
/// each bus's bytes in the frame there, and leaves here when frames started, which syncs came and on which buses other
/// nodes are. The server gets it with
/// `with_time_on`. Without the first of the two the node neither follows nor leads. The copies of a sync are not compared
/// with each other, and no vote is taken on them.
///
/// `M` guards it as it does the `RedundantCan`. `F` is the form of the buses' frames,
/// [CanFdFraming](ww_link::can::CanFdFraming) on CAN FD.
///
/// ```ignore
/// static SYNCS: BusSyncs<CriticalSectionRawMutex, 2> = BusSyncs::new();
/// static TIME: StaticCell<NodeTime<2>> = StaticCell::new();
/// let can = CAN.init(RedundantCan::new([tx_1, tx_2], EmbassyClock, window).with_own_bytes(&SYNCS));
/// let server = server
///     .with_chorus(node, shared_time)
///     .with_time_on(TIME.init(NodeTime::on_buses(PERIOD)), &CLOCK, &SYNCS);
/// ```
pub struct BusSyncs<M: RawMutex, const BUSES: usize, F = CanFraming> {
    state: Mutex<M, RefCell<State<BUSES>>>,
    form: PhantomData<fn() -> F>,
}

impl<M: RawMutex, const BUSES: usize, F> BusSyncs<M, BUSES, F> {
    /// Without a sync.
    pub const fn new() -> Self {
        BusSyncs {
            state: Mutex::new(RefCell::new(State {
                out: None,
                started: [None; BUSES],
                copies: [[None; COPIES_MAX]; BUSES],
                is_heard: [false; BUSES],
            })),
            form: PhantomData,
        }
    }

    fn with<Y>(&self, f: impl FnOnce(&mut State<BUSES>) -> Y) -> Y {
        self.state.lock(|state| f(&mut state.borrow_mut()))
    }

    /// The oldest copy: those of one bus come in their order.
    fn take_copy(&self) -> Option<SyncCopy> {
        self.with(|state| {
            let copies = state.copies.iter_mut().flatten();
            let oldest = copies
                .filter(|copy| copy.is_some())
                .min_by_key(|copy| copy.map(|copy| copy.stamp))?;
            oldest.take()
        })
    }

    /// A frame of [SyncsOut] that started, and its bus.
    fn take_started(&self) -> Option<(usize, TxStamp)> {
        self.with(|state| {
            let mut buses = state.started.iter_mut().enumerate();
            buses.find_map(|(bus, started)| started.take().map(|stamp| (bus, stamp)))
        })
    }
}

impl<M: RawMutex, const BUSES: usize, F> Default for BusSyncs<M, BUSES, F> {
    fn default() -> Self {
        Self::new()
    }
}

/// Where the sync is in a frame that starts with one.
fn sync_at<F: CanForm>(frame: &[u8]) -> Option<core::ops::Range<usize>> {
    let mut start = 0;
    if F::PACKED {
        let mut heads = BufReader::new(frame);
        let (kind, channel, _) = CanFdHead::read(&mut heads, ()).ok()?;
        if kind != MessageKind::Full || channel != Kind::Data1 as u8 {
            return None;
        }
        start = frame.len() - heads.bytes_left();
    }
    let at = start..start + SYNC_LEN;
    is_sync(frame.get(at.clone())?).then_some(at)
}

impl<M: RawMutex, const BUSES: usize, F: CanForm> OwnBytes<BUSES> for BusSyncs<M, BUSES, F> {
    const USED: bool = true;

    fn fill(&self, bus: usize, mark: u8, data: &mut [u8]) {
        let sync = sync_at::<F>(data).and_then(|at| data.get_mut(at));
        let Some(sync) = sync.and_then(|sync| <&mut [u8; SYNC_LEN]>::try_from(sync).ok()) else {
            return;
        };
        let bytes = self.with(|state| {
            let out = state.out.filter(|out| out.mark == mark)?;
            out.bytes.get(bus).copied()
        });
        match bytes {
            Some(bytes) => *sync = bytes,
            // a newer sync took its place: the start in the frame is that of another bus
            None => forget_start(sync),
        }
    }

    fn started(&self, bus: usize, stamp: TxStamp) {
        self.with(|state| {
            if let Some(started) = state.started.get_mut(bus) {
                *started = Some(stamp);
            }
        });
    }

    fn received(&self, bus: usize, frame: &CanRxFrame, data: &[u8]) -> bool {
        self.with(|state| {
            if let Some(is_heard) = state.is_heard.get_mut(bus) {
                *is_heard = true;
            }
        });
        let Some(id) = CanId::from_raw(frame.id).filter(|id| {
            frame.extended
                && id.packed == F::PACKED
                && id.destination == ALL
                && id.head.kind == MessageKind::Full
                && id.head.channel == Kind::Data1 as u8
        }) else {
            return false;
        };
        let Some(from) = CanNodeId::new(id.source) else {
            return false;
        };
        let mut bytes = [0; SYNC_LEN];
        match sync_at::<F>(data).and_then(|at| data.get(at)) {
            Some(sync) => bytes.copy_from_slice(sync),
            None => return false,
        }
        if let Some(stamp) = frame.stamp {
            let copy = SyncCopy {
                bus,
                from,
                stamp,
                bytes,
            };
            self.with(|state| {
                if let Some(copies) = state.copies.get_mut(bus) {
                    keep(copies, copy);
                }
            });
        }
        true
    }
}

/// Keeps `copy` in a free place, or else in that of the oldest one.
fn keep(copies: &mut [Option<SyncCopy>; COPIES_MAX], copy: SyncCopy) {
    // an empty place is less than any stamp
    let place = copies
        .iter_mut()
        .min_by_key(|copy| copy.map(|copy| copy.stamp));
    if let Some(place) = place {
        *place = Some(copy);
    }
}

/// A node's [NodeTime] on `BUSES` buses in its server, with the shared clock it steers.
pub struct TimingOn<'a, C, M: RawMutex, const BUSES: usize, W = CanFraming> {
    time: &'a mut NodeTime<BUSES>,
    clock: C,
    buses: &'a BusSyncs<M, BUSES, W>,
}

#[cfg(feature = "schedule")]
impl<C, M: RawMutex, const BUSES: usize, W> TimingOn<'_, C, M, BUSES, W> {
    pub(super) fn node_time(&mut self) -> &mut NodeTime<BUSES> {
        self.time
    }
}

impl<C, M: RawMutex, const BUSES: usize, W> sealed::Sealed for TimingOn<'_, C, M, BUSES, W> {}

/// A [Chorus] with a part in the bus's time on several buses: it steers the shared clock `C`.
pub type ChorusTimingOn<
    'a,
    F,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    D,
    C,
    M,
    const BUSES: usize,
    W,
> = Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D, TimingOn<'a, C, M, BUSES, W>>;

impl<'a, F, const GROUPS: usize, const SYNCS: usize, const BYTES: usize, const AT: usize, D>
    Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D>
{
    /// [Self::with_time] on several redundant CAN buses, whose
    /// [RedundantCan](crate::can::redundant::RedundantCan) has `buses` too.
    pub fn with_time_on<C: BusClock, M: RawMutex, W: CanForm, const BUSES: usize>(
        self,
        time: &'a mut NodeTime<BUSES>,
        clock: C,
        buses: &'a BusSyncs<M, BUSES, W>,
    ) -> ChorusTimingOn<'a, F, GROUPS, SYNCS, BYTES, AT, D, C, M, BUSES, W> {
        self.with_time_part(TimingOn { time, clock, buses })
    }
}

impl<
    F,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    D,
    C: BusClock,
    M: RawMutex,
    const BUSES: usize,
    W,
> Chorus<'_, F, GROUPS, SYNCS, BYTES, AT, D, TimingOn<'_, C, M, BUSES, W>>
{
    /// The node's part in the bus's time, to set its cable delay or see whom it follows.
    pub fn time(&mut self) -> &mut NodeTime<BUSES> {
        self.time_part().time
    }
}

impl<C: BusClock, M: RawMutex, const BUSES: usize, W> Time for TimingOn<'_, C, M, BUSES, W> {
    const SERVES: bool = true;

    /// The stamp is not used: it doesn't tell of which bus it is, and `buses` has the first copy too.
    fn receive(
        &mut self,
        now: Instant,
        from: Source,
        _stamp: Option<Instant>,
        message: &[u8],
    ) -> bool {
        let now = micros(now);
        if !self.time.receive(now, from, None, message, &mut self.clock) {
            return false;
        }
        while let Some(copy) = self.buses.take_copy() {
            let from = Source::Node(NodeId(UNib32(u32::from(copy.from.get()))));
            let stamp = micros(copy.stamp);
            self.time
                .receive_copy(copy.bus, now, from, stamp, &copy.bytes, &mut self.clock);
        }
        true
    }

    fn wake(&self, now: Instant) -> Option<Instant> {
        Some(Instant::from_micros(self.time.poll_at(micros(now)).raw()))
    }
}

impl<K, Tx: TimeTx<K>, C: BusClock, M: RawMutex, const BUSES: usize, W> TimeMedium<K, Tx>
    for TimingOn<'_, C, M, BUSES, W>
{
    fn poll_transmit<'b>(
        &mut self,
        now: Instant,
        uid_hash: Option<UidHash>,
        tx: &mut Tx,
        out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>> {
        // the driver of several buses leaves the stamps in `buses`
        while tx.take_tx_stamp().is_some() {}
        while let Some((bus, stamp)) = self.buses.take_started() {
            self.time
                .started_on(bus, stamp.mark, micros(stamp.started), &self.clock);
        }
        let is_heard = self
            .buses
            .with(|state| core::mem::replace(&mut state.is_heard, [false; BUSES]));
        let heard = is_heard
            .iter()
            .enumerate()
            .filter(|(_, is_heard)| **is_heard);
        for (bus, _) in heard {
            self.time.heard_on(bus, micros(now));
        }
        let own = tx.time_source().map(|node| candidate(node, uid_hash));
        let syncs = self.time.poll_each(micros(now), own, &mut self.clock)?;
        self.buses.with(|state| state.out = Some(syncs));
        let message = out.get_mut(..SYNC_LEN)?;
        message.copy_from_slice(syncs.bytes.first()?);
        Some(BusReply {
            to: Tx::every_node()?,
            priority: SYNC_PRIORITY,
            message,
            mark: Some(syncs.mark),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use embassy_sync::blocking_mutex::raw::NoopRawMutex;
    use ww_link::can::CanFdFraming;

    /// Sync 3 of a host's quality, with `prev` as its last byte.
    const fn sync(prev: u8) -> [u8; SYNC_LEN] {
        [0xb3, 0x60, 0, 0, 0, 0, 0, prev]
    }

    fn id<F: CanForm>(source: u8, kind: MessageKind) -> u32 {
        let head = ww_framer::can::CanHeadBits {
            kind,
            channel: Kind::Data1 as u8,
        };
        let id = CanId {
            priority: SYNC_PRIORITY,
            head,
            packed: F::PACKED,
            destination: ALL,
            source,
            count: 9,
        };
        id.to_raw()
    }

    /// `message` as the first one of a frame of form `F`.
    fn frame<F: CanForm>(message: &[u8; SYNC_LEN]) -> ([u8; 12], usize) {
        let mut frame = [0; 12];
        if !F::PACKED {
            frame[..SYNC_LEN].copy_from_slice(message);
            return (frame, SYNC_LEN);
        }
        let mut wr = wire_weaver::shrink_wrap::BufWriter::new(&mut frame);
        CanFdHead::write(MessageKind::Full, Kind::Data1 as u8, SYNC_LEN, &mut wr)
            .expect("room for the head");
        wr.write_raw_slice(message).expect("room for the sync");
        (frame, 12)
    }

    fn rx(id: u32, len: usize, stamp: u64) -> CanRxFrame {
        CanRxFrame {
            id,
            extended: true,
            len,
            stamp: Some(Instant::from_micros(stamp)),
        }
    }

    fn each_bus_has_its_bytes<F: CanForm, const BUSES: usize>() {
        let buses = BusSyncs::<NoopRawMutex, BUSES, F>::new();
        let bytes = core::array::from_fn(|bus| sync(10 + bus as u8));
        buses.with(|state| state.out = Some(SyncsOut { mark: 3, bytes }));
        for (bus, own) in bytes.iter().enumerate() {
            let (mut data, len) = frame::<F>(&bytes[0]);
            buses.fill(bus, 3, &mut data[..len]);
            assert_eq!(data, frame::<F>(own).0, "bus {bus}");
            // an older sync tells no time: its start would be that of another bus
            buses.fill(bus, 2, &mut data[..len]);
            assert_eq!(data, frame::<F>(&sync(0)).0, "bus {bus}");
        }
    }

    #[test]
    fn a_sync_goes_out_with_the_bytes_of_its_bus() {
        each_bus_has_its_bytes::<CanFraming, 2>();
        each_bus_has_its_bytes::<CanFraming, 3>();
        each_bus_has_its_bytes::<CanFdFraming, 2>();
        each_bus_has_its_bytes::<CanFdFraming, 3>();
    }

    fn copies_come_oldest_first<F: CanForm>() {
        let buses = BusSyncs::<NoopRawMutex, 3, F>::new();
        let whole = id::<F>(5, MessageKind::Full);
        // bus 1 brings three, more than are kept
        for (bus, stamp) in [(1, 100), (0, 130), (1, 350), (2, 90), (1, 600)] {
            let (data, len) = frame::<F>(&sync(bus as u8));
            assert!(buses.received(bus, &rx(whole, len, stamp), &data[..len]));
        }
        let copies = core::iter::from_fn(|| buses.take_copy());
        let mut expected = [(2, 90), (0, 130), (1, 350), (1, 600)].into_iter();
        for copy in copies {
            assert_eq!(copy.from.get(), 5);
            assert_eq!(copy.bytes, sync(copy.bus as u8));
            assert_eq!(expected.next(), Some((copy.bus, copy.stamp.as_micros())));
        }
        assert_eq!(expected.next(), None);
    }

    #[test]
    fn copies_are_taken_oldest_first() {
        copies_come_oldest_first::<CanFraming>();
        copies_come_oldest_first::<CanFdFraming>();
    }

    #[test]
    fn only_a_sync_is_kept() {
        let buses = BusSyncs::<NoopRawMutex, 2>::new();
        let whole = id::<CanFraming>(5, MessageKind::Full);
        let mut other = sync(1);
        other[0] = 0x13;
        assert!(!buses.received(0, &rx(whole, 8, 1), &other));
        // a piece of a longer message that looks like one, and the other form of frames
        let piece = id::<CanFraming>(5, MessageKind::Continue);
        assert!(!buses.received(0, &rx(piece, 8, 1), &sync(1)));
        let packed = id::<CanFdFraming>(5, MessageKind::Full);
        assert!(!buses.received(0, &rx(packed, 8, 1), &sync(1)));
        // from a node without an id
        let anonymous = id::<CanFraming>(0x61, MessageKind::Full);
        assert!(!buses.received(0, &rx(anonymous, 8, 1), &sync(1)));
        // without a stamp it tells no time, and still differs from bus to bus
        let mut unstamped = rx(whole, 8, 1);
        unstamped.stamp = None;
        assert!(buses.received(0, &unstamped, &sync(1)));
        assert!(buses.take_copy().is_none());
    }

    #[test]
    fn a_bus_with_other_nodes_is_known() {
        let buses = BusSyncs::<NoopRawMutex, 3>::new();
        let piece = id::<CanFraming>(5, MessageKind::Continue);
        assert!(!buses.received(1, &rx(piece, 8, 1), &[0; 8]));
        assert!(!buses.received(3, &rx(piece, 8, 1), &[0; 8]));
        assert_eq!(buses.with(|state| state.is_heard), [false, true, false]);
    }

    #[test]
    fn each_bus_tells_when_its_frame_started() {
        let buses = BusSyncs::<NoopRawMutex, 3>::new();
        let stamp = |started| TxStamp {
            mark: 3,
            started: Instant::from_micros(started),
        };
        buses.started(2, stamp(70));
        buses.started(0, stamp(50));
        buses.started(3, stamp(60));
        assert_eq!(buses.take_started(), Some((0, stamp(50))));
        assert_eq!(buses.take_started(), Some((2, stamp(70))));
        assert_eq!(buses.take_started(), None);
    }
}
