//! `ww_framer::uart` against the choices it was picked over (TR-7), on Cortex-M0+ code: COBS or SLIP escaping around a
//! frame of 64 bytes, and a bitwise or table CRC (`ww_crc/table-16`, `ww_crc/table-256`). Run under `qemu_icount`; the
//! first `mark_start`/`mark_end` pair is calibration, then one bracket each for
//! 1. CRC-16/IBM-SDLC of the frame,
//! 2. CRC-32/ISO-HDLC of the frame,
//! 3. COBS encode, its CRC-32 included,
//! 4. COBS decode, its CRC-32 included,
//! 5. SLIP encode without a CRC,
//! 6. SLIP decode without a CRC,
//! 7. SLIP encode of the worst frame (every byte escaped),
//! 8. SLIP decode of the worst frame.
//!
//! The bin prints the bytes on the line of each. A fault exits QEMU with an error instead of looping.
#![no_main]
#![no_std]

extern crate panic_semihosting;

use core::fmt::Write;
use core::hint::black_box;
use cortex_m_rt::{ExceptionFrame, entry, exception};
use cortex_m_semihosting::{debug, hio};
use ww_framer::uart::{Decoder, Encoder, encoded_len_max};

const FRAME_LEN: usize = 64;
const LINE_LEN: usize = 160;
const END: u8 = 0xc0;
const ESC: u8 = 0xdb;
const ESC_END: u8 = 0xdc;
const ESC_ESC: u8 = 0xdd;

#[inline(never)]
fn mark_start() {
    unsafe { core::arch::asm!("nop", options(nostack, preserves_flags)) }
}

#[inline(never)]
fn mark_end() {
    unsafe { core::arch::asm!("nop", "nop", options(nostack, preserves_flags)) }
}

#[exception]
unsafe fn HardFault(_frame: &ExceptionFrame) -> ! {
    debug::exit(debug::EXIT_FAILURE);
    loop {}
}

#[inline(never)]
fn slip_encode(frame: &[u8], line: &mut [u8; LINE_LEN]) -> usize {
    let mut len = 0;
    let mut put = |b: u8| {
        line[len] = b;
        len += 1;
    };
    put(END);
    for b in frame {
        match *b {
            END => {
                put(ESC);
                put(ESC_END);
            }
            ESC => {
                put(ESC);
                put(ESC_ESC);
            }
            b => put(b),
        }
    }
    put(END);
    len
}

#[inline(never)]
fn slip_decode(line: &[u8], frame: &mut [u8; LINE_LEN]) -> usize {
    let (mut len, mut escaped) = (0, false);
    for b in line {
        let b = match *b {
            END if len > 0 => return len,
            END => continue,
            ESC => {
                escaped = true;
                continue;
            }
            ESC_END if escaped => END,
            ESC_ESC if escaped => ESC,
            b => b,
        };
        escaped = false;
        frame[len] = b;
        len += 1;
    }
    0
}

#[inline(never)]
fn cobs_encode(frame: &[u8], line: &mut [u8; LINE_LEN]) -> usize {
    Encoder::new(frame).fill(line)
}

#[inline(never)]
fn cobs_decode(rx: &mut Decoder<[u8; LINE_LEN]>, line: &[u8]) -> usize {
    rx.staging_buf()[..line.len()].copy_from_slice(line);
    rx.commit(line.len());
    rx.next_packet().map_or(0, <[u8]>::len)
}

/// Runs `f` between the marks.
#[inline(always)]
fn count<R>(f: impl FnOnce() -> R) -> R {
    mark_start();
    let r = black_box(f());
    mark_end();
    r
}

#[entry]
fn main() -> ! {
    let mut stdout = hio::hstdout().unwrap();
    let mut frame = [0u8; FRAME_LEN];
    for (i, b) in frame.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(37) & 0x3f;
    }
    let worst = [END; FRAME_LEN];
    let mut line = [0u8; LINE_LEN];
    let mut out = [0u8; LINE_LEN];
    let mut rx = Decoder::new([0u8; LINE_LEN], FRAME_LEN);

    count(|| ());
    count(|| ww_crc::CRC16_IBM_SDLC.checksum(black_box(&frame)));
    count(|| ww_crc::CRC32_ISO_HDLC.checksum(black_box(&frame)));
    let cobs = count(|| cobs_encode(black_box(&frame), &mut line));
    assert!(cobs <= encoded_len_max(FRAME_LEN));
    assert_eq!(count(|| cobs_decode(&mut rx, &line[..cobs])), FRAME_LEN);
    let slip = count(|| slip_encode(black_box(&frame), &mut line));
    assert_eq!(count(|| slip_decode(&line[..slip], &mut out)), FRAME_LEN);
    let slip_worst = count(|| slip_encode(black_box(&worst), &mut line));
    assert_eq!(
        count(|| slip_decode(&line[..slip_worst], &mut out)),
        FRAME_LEN
    );
    writeln!(
        stdout,
        "frame={FRAME_LEN} cobs+crc32={cobs} slip={slip} slip worst={slip_worst}"
    )
    .unwrap();
    debug::exit(debug::EXIT_SUCCESS);
    loop {}
}
