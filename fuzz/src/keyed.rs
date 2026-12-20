//! `ww_framer` reassembling per sender (TR-26): up to `MAX_SENDERS` senders, each with its own `UdpFraming` framer
//! (`SeqPrefix`, a CRC-32 on every message), share one medium, and their frames arrive interleaved in any order that
//! keeps each sender's own order. The receiver has `SLOTS` slots keyed by sender, fewer than the senders at times.
//! The channel loses and corrupts frames, and the receiver aborts a sender's partial message now and then, as a
//! medium adapter does on a gap.
//!
//! Whatever happens, the receiver must not panic and every message it delivers must be one its key sent (the CRC);
//! unless a frame was corrupted, each sender's messages come at most once and in the order sent. Over an unimpaired
//! channel every unsplit message arrives, and with no more senders than slots and no abort every message arrives
//! without an eviction.

use arbitrary::Unstructured;
use ww_link::{FramingRx, FramingTx, UdpFraming};

const MAX_SENDERS: u8 = 5;
const SLOTS: usize = 3;
const MAX_FRAMES: usize = 256;
const MAX_SMALL_MSG: usize = 24;
const MAX_LARGE_MSG: usize = 200;
/// prefix + an End of 1 byte with an extended user kind head (2) and its CRC-32 (4); a Start with the longest head
/// (5) and 1 byte fits as well
const MIN_FRAME: usize = 8;
const MAX_FRAME: usize = 64;
const SLOT_LEN: usize = MAX_LARGE_MSG;
const RX_BUF: usize = SLOTS * SLOT_LEN + MAX_FRAME;

/// A message as sent: its user kind, its bytes, and whether a frame was flushed while writing it (it may be split).
struct Sent {
    user_kind: u8,
    message: Vec<u8>,
    split: bool,
}

/// What one input exercised, for the replay to check that the inputs reach the interesting cases.
#[derive(Default)]
pub struct Outcome {
    /// Messages delivered.
    pub delivered: usize,
    /// Messages delivered that were written over more than one frame.
    pub delivered_split: usize,
    /// Partial messages dropped by an eviction or an abort.
    pub dropped: u32,
}

/// Runs one input, panics on a broken property.
pub fn framer_keyed(data: &[u8]) -> Outcome {
    let mut u = Unstructured::new(data);
    let senders: u8 = u.int_in_range(1..=MAX_SENDERS).unwrap_or(1);
    let num_frames: usize = u.int_in_range(1..=MAX_FRAMES).unwrap_or(1);
    let frame_size: usize = u.int_in_range(MIN_FRAME..=MAX_FRAME).unwrap_or(MIN_FRAME);

    // ---------- Tx side: each sender's frames in its own order ----------
    let mut tx_bufs = vec![vec![0u8; frame_size]; senders as usize];
    let mut txs: Vec<_> = tx_bufs
        .iter_mut()
        .map(|b| FramingTx::<UdpFraming>::new(b))
        .collect();
    let mut sent: Vec<Vec<Sent>> = (0..senders).map(|_| Vec::new()).collect();
    let mut queues: Vec<Vec<Vec<u8>>> = (0..senders).map(|_| Vec::new()).collect();
    let mut total = 0usize;
    while total < num_frames {
        let s: u8 = u.int_in_range(0..=senders - 1).unwrap_or(0);
        let (tx, sent, queue) = (
            &mut txs[s as usize],
            &mut sent[s as usize],
            &mut queues[s as usize],
        );
        let user_kind: u8 = u.arbitrary().unwrap_or(0);
        let len: usize = if u.ratio(1, 6).unwrap_or(false) {
            u.int_in_range(0..=MAX_LARGE_MSG).unwrap_or(0)
        } else {
            u.int_in_range(0..=MAX_SMALL_MSG).unwrap_or(0)
        };
        let message: Vec<u8> = (0..len)
            .map(|i| (i as u8).wrapping_mul(31) ^ (sent.len() as u8) ^ s.wrapping_mul(0x55))
            .collect();
        let mut split = false;
        loop {
            match tx.write(user_kind, &message) {
                Ok(true) => break,
                Ok(false) => {
                    let n = tx.flush();
                    assert!(n > 0, "Ok(false) without any bytes written");
                    queue.push(tx.buf()[..n].to_vec());
                    total += 1;
                    // the flushed frame may hold a Start of it, or none of it
                    split = true;
                }
                Err(()) => panic!("Tx refused message: frame_size={frame_size} len={len}"),
            }
        }
        sent.push(Sent {
            user_kind,
            message,
            split,
        });
        if u.ratio(1, 3).unwrap_or(false) {
            let n = tx.flush();
            if n > 0 {
                queue.push(tx.buf()[..n].to_vec());
                total += 1;
            }
        }
    }
    for (tx, queue) in txs.iter_mut().zip(queues.iter_mut()) {
        let n = tx.flush();
        if n > 0 {
            queue.push(tx.buf()[..n].to_vec());
        }
    }

    // ---------- the medium: interleave, lose, corrupt ----------
    let mut heads = vec![0usize; senders as usize];
    let mut delivered: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut impaired = false;
    let mut corrupted = false;
    let left = |heads: &[usize]| -> Vec<u8> {
        (0..senders)
            .filter(|&s| heads[s as usize] < queues[s as usize].len())
            .collect()
    };
    loop {
        let ready = left(&heads);
        if ready.is_empty() {
            break;
        }
        let s = ready[u.choose_index(ready.len()).unwrap_or(0)];
        let mut frame = queues[s as usize][heads[s as usize]].clone();
        heads[s as usize] += 1;
        match u.int_in_range(0u8..=23).unwrap_or(0) {
            0 => impaired = true, // lost
            1 => {
                let bit = u.int_in_range(0..=frame.len() * 8 - 1).unwrap_or(0);
                frame[bit / 8] ^= 1 << (bit % 8);
                delivered.push((s, frame));
                impaired = true;
                corrupted = true;
            }
            _ => delivered.push((s, frame)),
        }
    }

    // ---------- Rx side ----------
    let mut rx_buf = vec![0u8; RX_BUF];
    let mut rx = FramingRx::<UdpFraming, u8, SLOTS>::with_slots(&mut rx_buf, SLOT_LEN);
    let mut next = vec![0usize; senders as usize];
    let mut received: Vec<Vec<bool>> = sent.iter().map(|s| vec![false; s.len()]).collect();
    let mut aborted = false;
    let mut outcome = Outcome::default();
    for (key, frame) in &delivered {
        if u.ratio(1, 32).unwrap_or(false) {
            let k: u8 = u.int_in_range(0..=senders - 1).unwrap_or(0);
            aborted |= rx.abort(k);
        }
        if rx.free() < frame.len() {
            assert!(corrupted, "overflow without a corrupted frame");
            rx.reset();
        }
        if rx.stage_keyed(*key, frame).is_err() {
            panic!(
                "frame of {} B does not fit, free {}",
                frame.len(),
                rx.free()
            );
        }
        loop {
            rx.reassemble();
            let Some((k, user_kind, message)) = rx.keyed_message() else {
                break;
            };
            assert_eq!(
                k, *key,
                "a message comes out under the key of the frame it ends in"
            );
            let ours = &sent[k as usize];
            let is_it = |s: &Sent| s.user_kind == user_kind && s.message.as_slice() == message;
            if corrupted {
                assert!(
                    ours.iter().any(is_it),
                    "sender {k}: message (kind {user_kind}, {} B) was not sent",
                    message.len()
                );
            } else {
                let Some(at) = ours[next[k as usize]..].iter().position(is_it) else {
                    panic!(
                        "sender {k}: message (kind {user_kind}, {} B) was not sent, or out of order",
                        message.len()
                    );
                };
                next[k as usize] += at + 1;
                received[k as usize][next[k as usize] - 1] = true;
            }
            outcome.delivered += 1;
            outcome.delivered_split += usize::from(message.len() > frame_size);
        }
    }
    let stats = rx.slot_stats();
    outcome.dropped = stats.evicted + stats.aborted;

    if impaired {
        return outcome;
    }
    for (s, (sent, got)) in sent.iter().zip(&received).enumerate() {
        for (i, (m, got)) in sent.iter().zip(got).enumerate() {
            if !m.split {
                assert!(*got, "sender {s}: unsplit message #{i} lost");
            } else if usize::from(senders) <= SLOTS && !aborted {
                assert!(
                    *got,
                    "sender {s}: split message #{i} lost with a slot for every sender"
                );
            }
        }
    }
    if usize::from(senders) <= SLOTS {
        assert_eq!(stats.evicted, 0, "an eviction with a slot for every sender");
    }
    outcome
}
