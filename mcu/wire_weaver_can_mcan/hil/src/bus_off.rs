//! Question 2: when does a cancellation end while the controller is bus-off?
//!
//! For frames that waited when the controller left the bus, and for one that was requested after that.

use canzone::FdCan;
use canzone::fdcan::Transmit;
use defmt::{info, unwrap};
use embassy_time::Duration;

use crate::board::ROOM;
use crate::frames::{Kind, queue};
use crate::registers::{Timeline, Tx};

/// How long the controller stays bus-off after the cancellation.
const STAY: Duration = Duration::from_millis(5);

/// More than a recovery takes: 129 times 11 recessive bits are 1.4 ms.
const RECOVERY: Duration = Duration::from_millis(100);

#[derive(Copy, Clone, PartialEq, Eq)]
enum Requested {
    Before,
    During,
}

/// Asks once for each kind of frame. Sends frames of `kind` until the controller is bus-off, however long that takes.
pub fn run<M: Transmit>(name: &str, can: &mut FdCan<M>, kind: Kind) {
    for requested in [Requested::Before, Requested::During] {
        let what = match requested {
            Requested::Before => "frames that waited before it",
            Requested::During => "a frame requested during it",
        };
        info!("--- bus-off, {}, {}: sends until bus-off", name, what);
        ask(can, kind, requested);
    }
}

fn ask<M: Transmit>(can: &mut FdCan<M>, kind: Kind, requested: Requested) {
    // leaves room for one that is requested later
    let room = match requested {
        Requested::Before => ROOM,
        Requested::During => 1,
    };
    while !can.is_bus_off() {
        if (Tx::read().pending.count_ones() as usize) < room {
            queue(can, kind);
        }
    }
    let waited = Tx::read().pending;
    let element = match requested {
        Requested::Before => None,
        Requested::During => queue(can, kind),
    };
    let cancelled = waited | element.map_or(0, |element| 1u32 << element);
    let mut timeline = Timeline::start();
    timeline.record(Duration::from_micros(100), |_| false);
    can.cancel_pending();
    timeline.record(STAY, |_| false);
    let stayed = unwrap!(timeline.last(), "the first look is always kept");
    unwrap!(can.recover_from_bus_off());
    timeline.record(RECOVERY, |tx| !tx.is_bus_off);
    timeline.record(Duration::from_millis(1), |_| false);

    info!("waited {:08b}, requested in bus-off: {}", waited, element);
    info!(
        "cancelled at 100 us, recovery after {} ms more",
        STAY.as_millis()
    );
    timeline.print();
    if requested == Requested::During && element.is_none() {
        info!("ANSWER 2: none, the FIFO took no frame in bus-off");
    } else if !stayed.is_bus_off {
        info!("ANSWER 2: none, the controller came back by itself");
    } else if stayed.pending == 0 {
        let ended = timeline.first(|tx| tx.pending == 0);
        let ended = ended.map(|at| at.as_micros());
        info!(
            "ANSWER 2: the cancellation ENDS IN BUS-OFF, at {} us",
            ended
        );
    } else {
        info!(
            "ANSWER 2: the cancellation WAITS, {:08b} pending until the recovery",
            stayed.pending
        );
    }
    let end = unwrap!(timeline.last(), "the first look is always kept");
    info!(
        "after the recovery: pending {:08b}, bus-off {}, a cancelled frame was sent: {}",
        end.pending,
        end.is_bus_off,
        end.sent & cancelled != 0
    );
    can.cancel_pending();
    Timeline::start().record(STAY, |tx| tx.pending == 0);
}
