//! Question 1: is the TX FIFO empty after all its requests were cancelled in one write to TXBCR, with one frame on the
//! wire?
//!
//! RM0444 Rev 6 on the Tx FIFO: "If a Tx buffer element is cancelled at the get index, the get index is incremented to the
//! next Tx buffer with pending transmission request". It doesn't say where it goes when no other request is pending.

use canzone::FdCan;
use canzone::fdcan::Transmit;
use defmt::info;
use embassy_time::{Duration, Instant};
use heapless::Vec;

use crate::board::ROOM;
use crate::frames::{Kind, queue};
use crate::registers::{Timeline, Tx, is_sending};

/// More than all frames of the FIFO take: 8 of 130 us.
const ALL_SENT: Duration = Duration::from_millis(5);

/// Asks once for each place of the put index.
pub fn run<M: Transmit>(name: &str, can: &mut FdCan<M>) {
    for turn in 0..ROOM {
        info!("--- empty FIFO, {}, turn {}", name, turn);
        // one frame moves the indices on
        queue(can, Kind::Classic);
        Timeline::start().record(ALL_SENT, |tx| tx.pending == 0);
        can.cancel_pending();
        Timeline::start().record(ALL_SENT, |tx| tx.pending == 0);
        ask(can);
        check_order(can);
    }
}

fn ask<M: Transmit>(can: &mut FdCan<M>) {
    let before = Tx::read();
    let mut queued = 0;
    while queued < ROOM && queue(can, Kind::Classic).is_some() {
        queued += 1;
    }
    let end = Instant::now() + Duration::from_millis(1);
    while !is_sending() && Instant::now() < end {}
    let is_on_wire = is_sending();
    let mut timeline = Timeline::start();
    let cancelled = can.cancel_pending();
    // on to the end of the attempt, and longer than any frame
    timeline.record(Duration::from_millis(1), |_| false);
    info!(
        "put index {}, {} queued, {} cancelled, one on the wire: {}",
        before.put, queued, cancelled, is_on_wire
    );
    timeline.print();
    let ended = timeline.first(|tx| tx.pending == 0);
    let empty = timeline.first(|tx| tx.pending == 0 && usize::from(tx.free) == ROOM);
    match (ended, empty) {
        (Some(ended), Some(empty)) => info!(
            "ANSWER 1: EMPTY, {} us after the last request ended",
            (empty - ended).as_micros()
        ),
        (Some(_), None) => info!(
            "ANSWER 1: NOT EMPTY, {} of {} free 1 ms later",
            timeline.last().map(|tx| tx.free),
            ROOM
        ),
        (None, _) => info!("ANSWER 1: none, a request didn't end within 1 ms"),
    }
}

/// Whether the FIFO has all its room after that, and sends in the order the frames were queued.
fn check_order<M: Transmit>(can: &mut FdCan<M>) {
    let mut queued: Vec<u8, ROOM> = Vec::new();
    while !queued.is_full()
        && let Some(element) = queue(can, Kind::Classic)
    {
        // it has room: `is_full` was asked
        let _ = queued.push(element);
    }
    let requested = queued
        .iter()
        .fold(0, |mask, element| mask | 1u32 << element);
    // a sent bit is cleared by the request of its element
    let mut sent: Vec<u8, ROOM> = Vec::new();
    let end = Instant::now() + ALL_SENT;
    while !sent.is_full() && Instant::now() < end {
        let bits = Tx::read().sent & requested;
        let new = (0..32).find(|n| bits & 1 << n != 0 && !sent.contains(n));
        if let Some(element) = new {
            let _ = sent.push(element);
        }
    }
    let waiting = can.cancel_pending();
    Timeline::start().record(ALL_SENT, |tx| tx.pending == 0);
    info!(
        "queued in elements {}, sent {}",
        queued.as_slice(),
        sent.as_slice()
    );
    if waiting > 0 && sent.is_empty() {
        info!("ORDER: not checked, nobody acknowledges");
    } else if queued.len() == ROOM && queued == sent {
        info!("ORDER: right, with all the room");
    } else {
        info!(
            "ORDER: WRONG or less room, {} of {} queued",
            queued.len(),
            ROOM
        );
    }
}
