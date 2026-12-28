//! Stops from the other board, from the start of their frame to the first line of the function; and stops to it.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use embassy_time::{Duration, Instant as Now, Timer};
use wire_weaver_can_mcan::Stop;
use ww_device::can::hold::{CanStop, TxFrame};
use ww_device::{Instant, Priority};
use ww_framer::can::CanHeadBits;
use ww_link::CanId;
use ww_link::can::ALL;

use crate::board;
use crate::driver::Can;
use crate::stats::{Spread, add};
use crate::trace;

/// From one stop to the next.
const PERIOD: Duration = Duration::from_millis(100);
/// How much later in the cycle of the schedule each stop goes out, µs: it has no common factor with the cycle.
const SHIFT: u64 = 1_373;

/// µs from the start of the frame to the function, in steps of 5.
pub static TO_FUNCTION: Spread<80> = Spread::new(0, 5);
/// Stops whose function didn't run, or ran too long ago to know when.
pub static UNKNOWN: AtomicU32 = AtomicU32::new(0);
/// Stops this board sent.
pub static SENT: AtomicU32 = AtomicU32::new(0);
/// Stops the driver didn't take.
pub static REFUSED: AtomicU32 = AtomicU32::new(0);
/// Whether this board sends stops.
pub static IS_ON: AtomicBool = AtomicBool::new(true);

/// A call of the function.
struct Call {
    id: AtomicU32,
    /// The low bits of the time, µs
    at: AtomicU32,
}

/// The last ones. Written by the interrupt of the stops.
static CALLS: [Call; 4] = [const {
    Call {
        id: AtomicU32::new(u32::MAX),
        at: AtomicU32::new(0),
    }
}; 4];
static NEXT: AtomicU32 = AtomicU32::new(0);

/// The function of the `StopReceiver`, in the interrupt.
pub fn on_stop(stop: Stop<'_>) {
    let at = Now::now().as_micros() as u32;
    let next = NEXT.load(Relaxed);
    if let Some(call) = CALLS.get(next as usize % CALLS.len()) {
        // invalid until both are written
        call.id.store(u32::MAX, Relaxed);
        call.at.store(at, Relaxed);
        call.id.store(stop.id.to_raw(), Relaxed);
    }
    NEXT.store(next.wrapping_add(1), Relaxed);
}

/// The server got the stop `id`, whose frame started at `started`. The function ran before.
pub fn received(id: u32, started: Instant) {
    match CALLS.iter().find(|call| call.id.load(Relaxed) == id) {
        Some(call) => {
            let at = call.at.load(Relaxed);
            // the same identifier comes again after 64 stops
            call.id.store(u32::MAX, Relaxed);
            let took = at.wrapping_sub(started.as_micros() as u32) as i32;
            TO_FUNCTION.note(took);
            // the next stop comes 100 ms later, so what the interrupt noted last is this one
            trace::LATEST_STOP.keep(took.max(0) as u32);
        }
        None => add(&UNKNOWN, 1),
    }
}

/// Sends a stop to every node each 100 ms, each time at another moment of the cycle.
#[embassy_executor::task]
pub async fn send(mut can: Can) {
    let start = Now::now();
    let id = CanId {
        priority: Priority::HIGHEST,
        head: CanHeadBits::default(),
        packed: true,
        destination: ALL,
        source: board::NODE,
        count: 0, // the driver counts
    };
    for n in 0u64.. {
        let shift = Duration::from_micros(n * SHIFT % u64::from(crate::node::EVERY));
        Timer::at(start + PERIOD * n as u32 + shift).await;
        if !IS_ON.load(Relaxed) {
            continue;
        }
        let frame = TxFrame {
            id: id.to_raw(),
            data: &[0; 8],
            mark: None,
        };
        add(
            if can.send_stop(frame) {
                &SENT
            } else {
                &REFUSED
            },
            1,
        );
    }
}
