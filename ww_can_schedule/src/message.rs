//! How long the frame of a published value is: a `ww_chorus` `Publish` message, framed as `ww_link` frames it on CAN.
//!
//! The bus API only knows the length of the value, so the message around it is counted here. `wire_weaver_client`
//! checks the counts against real frames.

use ww_version::GlobalTypeId;

use crate::frame_time::{FD_FRAME_LEN, padded_len};
use crate::{BitRates, ResourceId};

/// The bytes of the message that tells the bus's time.
pub const SYNC_LEN: usize = 8;

/// The nibbles of a number on the wire, 3 bits of it in each (`UNib32`).
const fn nibbles(number: u32) -> usize {
    let mut rest = number >> 3;
    let mut count = 1;
    while rest != 0 {
        rest >>= 3;
        count += 1;
    }
    count
}

/// The bytes of the message that publishes a value of `value_len` bytes: `Publish` for an item at the top level of its
/// trait, `PublishPath` for one deeper in it.
///
/// # Panics
///
/// When `path` is empty.
pub const fn published_len(
    trait_gid: GlobalTypeId,
    path: &[ResourceId],
    value_len: usize,
) -> usize {
    assert!(!path.is_empty(), "an item has a path of one id or more");
    // the kind of the message is a nibble
    let mut head = 1 + nibbles(trait_gid.id.0);
    let mut i = 0;
    while i < path.len() {
        head += nibbles(path[i].0);
        i += 1;
    }
    // the length of a path stands behind the value
    let path_len = if path.len() == 1 {
        0
    } else {
        nibbles(path.len() as u32).div_ceil(2)
    };
    head.div_ceil(2) + value_len + path_len
}

/// The payload of the frame that carries a message of `message_len` bytes alone, `None` when it needs more than one
/// frame.
///
/// A CAN FD frame starts with the head of the message and is padded to a length that a DLC stands for. On classic CAN
/// the head is in the identifier.
pub const fn frame_len(message_len: usize, rates: BitRates) -> Option<usize> {
    if message_len > rates.frame_len_max() {
        return None;
    }
    if rates.data.is_none() {
        return Some(message_len);
    }
    let (_, head) = frame_head(message_len, rates);
    let len = head + message_len;
    if len > FD_FRAME_LEN {
        return None;
    }
    Some(padded_len(len))
}

/// The bytes in front of a message of `message_len` bytes in the frame that carries it alone, and how many of them there
/// are: a whole message on the channel of the bus API. None on classic CAN, where they are in the identifier.
pub const fn frame_head(message_len: usize, rates: BitRates) -> ([u8; 2], usize) {
    // `mmuu_0lll`, or `mmuu_10ll llll_llll` from 8 bytes on, for a whole message (0) of channel 1
    const WHOLE: u8 = 0b0001_0000;
    if rates.data.is_none() {
        ([0; 2], 0)
    } else if message_len <= 7 {
        ([WHOLE | message_len as u8, 0], 1)
    } else {
        let high = WHOLE | 0b1000 | (message_len >> 8) as u8 & 0b11;
        ([high, message_len as u8], 2)
    }
}
