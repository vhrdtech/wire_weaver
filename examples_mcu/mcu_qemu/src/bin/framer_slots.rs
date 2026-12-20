//! `ww_framer` receive path on 8-byte CAN frames (TR-26): the flash and stack of `FramedRx` with one assembly slot,
//! and with three slots keyed by sender. Messages of 3, 20 and 150 bytes, split messages with a CRC-16, as
//! `link_tour`'s CAN framing. One sender by default; with `--features framer-keyed`, three senders whose frames
//! interleave, each one keyed by its (source, priority). Built for `thumbv6m-none-eabi` at `fw-z` with
//! `-Z emit-stack-sizes`, `receive` is the function to read in the ELF. Under `qemu_icount` (Cortex-M3), the first
//! `mark_start`/`mark_end` pair is calibration, the second brackets the receive loop. A fault exits QEMU with an
//! error instead of looping.
#![no_main]
#![no_std]

extern crate panic_semihosting;

use core::fmt::Write;
use cortex_m_rt::{ExceptionFrame, entry, exception};
use cortex_m_semihosting::{debug, hio};
use static_cell::ConstStaticCell;
use ww_framer::crc::{Crc16Usb, CrcChecksum};
use ww_framer::framed::U2Head;
use ww_framer::traits::NopTail;
use ww_framer::{FramedRx, Tx};

const FRAME: usize = 8;
const MESSAGE_MAX: usize = 160;
const MESSAGES: usize = 30;
const MAX_FRAMES: usize = 1024;

#[cfg(not(feature = "framer-keyed"))]
const SENDERS: usize = 1;
#[cfg(feature = "framer-keyed")]
const SENDERS: usize = 3;

/// The medium's sender of a frame: CAN source id and priority class.
#[derive(Copy, Clone, Default, PartialEq)]
struct Key {
    src: u8,
    priority: u8,
}

type CanTx<'a> = Tx<'a, U2Head, CrcChecksum<Crc16Usb>, NopTail>;
#[cfg(not(feature = "framer-keyed"))]
type CanRx<'a> = FramedRx<'a, U2Head, CrcChecksum<Crc16Usb>, NopTail>;
#[cfg(feature = "framer-keyed")]
type CanRx<'a> = FramedRx<
    'a,
    U2Head,
    CrcChecksum<Crc16Usb>,
    NopTail,
    ww_framer::prefix::NopPrefix,
    Key,
    SENDERS,
>;

#[inline(never)]
fn mark_start() {
    // SAFETY: a nop touches no memory, stack or flags.
    unsafe { core::arch::asm!("nop", options(nostack, preserves_flags)) }
}

#[inline(never)]
fn mark_end() {
    // SAFETY: nops touch no memory, stack or flags.
    unsafe { core::arch::asm!("nop", "nop", options(nostack, preserves_flags)) }
}

#[exception]
unsafe fn HardFault(_frame: &ExceptionFrame) -> ! {
    debug::exit(debug::EXIT_FAILURE);
    loop {
        cortex_m::asm::wfi();
    }
}

static FRAMES: ConstStaticCell<[[u8; FRAME]; MAX_FRAMES]> =
    ConstStaticCell::new([[0; FRAME]; MAX_FRAMES]);
static LENS: ConstStaticCell<[u8; MAX_FRAMES]> = ConstStaticCell::new([0; MAX_FRAMES]);
static KEYS: ConstStaticCell<[Key; MAX_FRAMES]> = ConstStaticCell::new(
    [Key {
        src: 0,
        priority: 0,
    }; MAX_FRAMES],
);
static ASSEMBLY: ConstStaticCell<[u8; SENDERS * MESSAGE_MAX + FRAME]> =
    ConstStaticCell::new([0; SENDERS * MESSAGE_MAX + FRAME]);

#[entry]
fn main() -> ! {
    mark_start();
    mark_end();
    let frames = FRAMES.take();
    let lens = LENS.take();
    let keys = KEYS.take();
    let n_frames = make_frames(frames, lens, keys);

    let assembly = ASSEMBLY.take();
    #[cfg(not(feature = "framer-keyed"))]
    let mut rx = CanRx::new(assembly);
    #[cfg(feature = "framer-keyed")]
    let mut rx = CanRx::with_slots(assembly, MESSAGE_MAX);
    mark_start();
    let (got, bytes) = receive(
        &mut rx,
        &frames[..n_frames],
        &lens[..n_frames],
        &keys[..n_frames],
    );
    mark_end();
    let mut stdout = hio::hstdout().unwrap();
    writeln!(
        stdout,
        "senders={SENDERS} frames={n_frames} messages={got} bytes={bytes}"
    )
    .unwrap();
    writeln!(stdout, "FramedRx: {} B", core::mem::size_of::<CanRx<'_>>()).unwrap();
    debug::exit(debug::EXIT_SUCCESS);
    loop {
        cortex_m::asm::wfi();
    }
}

/// Every sender's messages, its frames interleaved with the others' one by one.
fn make_frames(frames: &mut [[u8; FRAME]], lens: &mut [u8], keys: &mut [Key]) -> usize {
    let mut message = [0u8; 150];
    for (i, b) in message.iter_mut().enumerate() {
        *b = i as u8;
    }
    let mut bufs = [[0u8; FRAME]; SENDERS];
    let mut txs = bufs.each_mut().map(|buf| CanTx::new(buf));
    let mut next = [0usize; SENDERS];
    let mut n = 0;
    loop {
        let mut wrote = false;
        for (s, tx) in txs.iter_mut().enumerate() {
            if next[s] == MESSAGES {
                continue;
            }
            let len = [3, 20, 150][(next[s] + s) % 3];
            if tx
                .write(0, &message[..len])
                .expect("a message fits a U2Head")
            {
                next[s] += 1;
            }
            let flushed = tx.flush();
            if flushed > 0 {
                frames[n][..flushed].copy_from_slice(&tx.buf()[..flushed]);
                lens[n] = flushed as u8;
                keys[n] = Key {
                    src: s as u8 + 1,
                    priority: 2,
                };
                n += 1;
            }
            wrote = true;
        }
        if !wrote {
            return n;
        }
    }
}

#[inline(never)]
fn receive(
    rx: &mut CanRx<'_>,
    frames: &[[u8; FRAME]],
    lens: &[u8],
    keys: &[Key],
) -> (usize, usize) {
    let (mut got, mut bytes) = (0usize, 0usize);
    for f in 0..frames.len() {
        let frame = core::hint::black_box(&frames[f][..lens[f] as usize]);
        #[cfg(not(feature = "framer-keyed"))]
        let _ = keys;
        #[cfg(not(feature = "framer-keyed"))]
        rx.stage(frame).expect("a frame fits the staging area");
        #[cfg(feature = "framer-keyed")]
        rx.stage_keyed(keys[f], frame)
            .expect("a frame fits the staging area");
        loop {
            rx.reassemble();
            match rx.message() {
                Some((_, m)) => {
                    got += 1;
                    bytes += m.len();
                }
                None => break,
            }
        }
    }
    (got, bytes)
}
