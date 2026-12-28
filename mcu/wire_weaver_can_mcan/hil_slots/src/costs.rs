//! What the single calls of canzone take, in cycles, measured once before the bench starts.
//!
//! A slot of 6 bytes takes about as many microseconds on both boards, though one CPU is much faster than the other. That
//! speaks for a wait in the controller and against copies, and these numbers tell where it is. The interrupts are off
//! meanwhile, and no critical section is part of them.

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use canzone::{ConfigMode, ExtendedId, FdCan, Id, TxFrameHeader};
use ww_device::Priority;
use ww_framer::can::CanHeadBits;
use ww_link::CanId;

use crate::{board, cycles};

/// Frames that are queued behind each other: the first one finds an idle controller, the others a busy one.
const FRAMES: usize = 3;
/// The FIFO of the STM32G0B1 has no more room.
const _: () = assert!(FRAMES <= board::ROOM, "room for each frame");
/// A node id that nobody on this bus has.
const NOBODY: u8 = 60;

/// The cycles of a call, one for each frame.
pub struct Cost {
    pub name: &'static str,
    cycles: [AtomicU32; FRAMES],
}

impl Cost {
    const fn new(name: &'static str) -> Self {
        Cost {
            name,
            cycles: [const { AtomicU32::new(0) }; FRAMES],
        }
    }

    fn note<R>(&self, n: usize, call: impl FnOnce() -> R) -> R {
        let start = cycles::now();
        let result = call();
        let took = cycles::since(start);
        if let Some(cycles) = self.cycles.get(n) {
            cycles.store(took, Relaxed);
        }
        result
    }

    pub fn cycles(&self) -> [u32; FRAMES] {
        [0, 1, 2].map(|n| self.cycles.get(n).map_or(0, |cycles| cycles.load(Relaxed)))
    }
}

static COPY: Cost = Cost::new("copy 64 bytes");
static CLOCK: Cost = Cost::new("read the clock");
static PREPARE: Cost = Cost::new("prepare_transmit");
static START: Cost = Cost::new("start_transmit");
static PENDING: Cost = Cost::new("tx_pending_count");
static OUTCOME: Cost = Cost::new("outcome");
static ON_BUS: Cost = Cost::new("bus_off_state");
static EMPTY: Cost = Cost::new("tx_fifo_is_empty");
static CANCEL: Cost = Cost::new("cancel_pending");
static READ: Cost = Cost::new("read_tx_frame");
pub static ALL: [&Cost; 10] = [
    &COPY, &CLOCK, &PREPARE, &START, &PENDING, &OUTCOME, &ON_BUS, &EMPTY, &CANCEL, &READ,
];

/// Measures with frames that no node takes, and gives the controller back as it was. Without another board on the bus
/// they aren't sent, which changes nothing here.
pub fn measure(can: FdCan<ConfigMode>) -> FdCan<ConfigMode> {
    let id = CanId {
        priority: Priority::saturating(0),
        head: CanHeadBits::default(),
        packed: false,
        destination: NOBODY,
        source: board::NODE,
        count: 0,
    };
    let id = ExtendedId::new(id.to_raw()).expect("an identifier has 29 bits");
    let header = TxFrameHeader::fd_brs(Id::Extended(id));
    let mut can = can
        .into_normal()
        .map_err(|(error, _)| error)
        .expect("the bus is idle for 11 bits within the timeout");
    let from = [0x5A; 64];
    let mut data = [0; 64];
    let mut requests = [const { None }; FRAMES];
    for (n, request) in requests.iter_mut().enumerate() {
        COPY.note(n, || {
            data.copy_from_slice(core::hint::black_box(&from));
            core::hint::black_box(&mut data);
        });
        CLOCK.note(n, embassy_time::Instant::now);
        let prepared = PREPARE.note(n, || can.prepare_transmit(header, &data));
        let prepared = prepared.expect("the FIFO has room for it");
        let started = START.note(n, || can.start_transmit(prepared));
        let started = started.expect("nothing else uses the FIFO");
        PENDING.note(n, || can.tx_pending_count());
        // the result is of no interest, only its time
        _ = OUTCOME.note(n, || started.outcome());
        ON_BUS.note(n, || can.bus_off_state());
        *request = Some(started);
    }
    for (n, request) in requests.iter().enumerate() {
        EMPTY.note(n, || can.tx_fifo_is_empty());
        CANCEL.note(n, || can.cancel_pending());
        if let Some(request) = request {
            // the frame is there until the configuration mode, however it ended
            _ = READ.note(n, || can.read_tx_frame(request, &mut data));
        }
    }
    // it empties the FIFO
    can.into_config_mode()
        .map_err(|(error, _)| error)
        .expect("the controller ends its frame within the timeout")
}
