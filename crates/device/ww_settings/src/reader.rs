//! [read]: a settings group for a program that only reads it, a bootloader say, without a [Store](crate::Store).
//!
//! It gives what [Settings::load](crate::Settings::load) gives, from the same flash. It keeps no table of keys, looks for
//! no free space and isn't async, so it takes less flash and RAM than a store.

use core::ops::Range;

use embedded_storage::nor_flash::NorFlash;

use crate::group::SettingsGroup;
use crate::record::{self, Record, RecordError};
use crate::store::{CRC, ITEM_HEADER_LEN, ITEM_TAG, Key, MAX_WORD, PAGE_HEADER_LEN, PAGE_MAGIC};

/// Bytes read at once: a multiple of every flash word.
const CHUNK: usize = MAX_WORD;

/// Why [read] gives no settings.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ReadError<E> {
    /// The flash failed.
    Flash(E),
    /// The record is longer than `N` bytes.
    TooBig,
    /// This program can't read the record, see [LoadReport::unreadable](crate::LoadReport::unreadable).
    Unreadable(RecordError),
}

/// An item of a page whose crc32 is right.
struct Item {
    key: u8,
    seq: u32,
    addr: u32,
    len: usize,
}

/// The group stored under `key` in `range` of `flash`, the range of its [Store](crate::Store): every field not in the
/// record is at its default. `None` when nothing is stored. Nothing is written.
///
/// `N` is the largest record, as for [Settings](struct@crate::Settings). `flash` must read a word that a power cut left with an
/// ECC error as any bytes, not fail, as for the store.
pub fn read<G: SettingsGroup, const N: usize, S: NorFlash>(
    flash: &mut S,
    range: Range<u32>,
    key: Key,
) -> Result<Option<G>, ReadError<S::Error>> {
    const {
        assert!(
            word::<S>() <= MAX_WORD && word::<S>().is_multiple_of(S::READ_SIZE),
            "the store takes words up to 32 bytes that READ_SIZE divides"
        )
    };
    let Some(item) = newest(flash, range, key).map_err(ReadError::Flash)? else {
        return Ok(None);
    };
    let mut bytes = [0; N];
    let bytes = bytes.get_mut(..item.len).ok_or(ReadError::TooBig)?;
    flash
        .read(item.addr + ITEM_HEADER_LEN as u32, bytes)
        .map_err(ReadError::Flash)?;
    let record = Record::parse(bytes).map_err(ReadError::Unreadable)?;
    let mut value = G::defaults();
    record::decode(&record, &mut value)
        .map_err(|e| ReadError::Unreadable(RecordError::Malformed(e)))?;
    Ok(Some(value))
}

/// The flash word, as `Store` has it.
const fn word<S: NorFlash>() -> usize {
    if S::WRITE_SIZE > S::READ_SIZE {
        S::WRITE_SIZE
    } else {
        S::READ_SIZE
    }
}

/// `len` bytes, padded to the flash word.
const fn padded<S: NorFlash>(len: usize) -> u32 {
    (len.div_ceil(word::<S>()) * word::<S>()) as u32
}

/// The current record of `key`: the one with the highest `seq`, on a tie the one on the page with the higher `page_seq`.
fn newest<S: NorFlash>(
    flash: &mut S,
    range: Range<u32>,
    key: Key,
) -> Result<Option<Item>, S::Error> {
    let mut found: Option<(u32, Item)> = None;
    let mut page = range.start;
    while page < range.end {
        let end = page + S::ERASE_SIZE as u32;
        let mut addr = page + padded::<S>(PAGE_HEADER_LEN);
        if let Some(page_seq) = page_seq(flash, page)? {
            while addr < end {
                let Some(item) = item_at(flash, addr, end)? else {
                    // erased, or what a cut left: a word further
                    addr += word::<S>() as u32;
                    continue;
                };
                addr += padded::<S>(ITEM_HEADER_LEN + item.len);
                let is_newer = found
                    .as_ref()
                    .is_none_or(|(on, last)| (item.seq, page_seq) >= (last.seq, *on));
                if item.key == key.0 && is_newer {
                    found = Some((page_seq, item));
                }
            }
        }
        page = end;
    }
    Ok(found.map(|(_, item)| item))
}

/// The first bytes at `addr`, a header and the padding after it.
fn head<S: NorFlash>(flash: &mut S, addr: u32) -> Result<[u8; CHUNK], S::Error> {
    const { assert!(PAGE_HEADER_LEN == ITEM_HEADER_LEN) };
    let mut bytes = [0; CHUNK];
    let len = padded::<S>(ITEM_HEADER_LEN) as usize;
    flash.read(addr, &mut bytes[..len])?;
    Ok(bytes)
}

/// The number in the four bytes from `at`, which is in `bytes`.
fn number(bytes: &[u8; CHUNK], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// The `page_seq` of a page with a valid header.
fn page_seq<S: NorFlash>(flash: &mut S, page: u32) -> Result<Option<u32>, S::Error> {
    let head = head(flash, page)?;
    let is_valid = head[..4] == PAGE_MAGIC && CRC.checksum(&head[..8]) == number(&head, 8);
    Ok(is_valid.then(|| number(&head, 4)))
}

/// The item at `addr` of the page that ends at `end`, `None` when there is none or its crc32 is wrong.
fn item_at<S: NorFlash>(flash: &mut S, addr: u32, end: u32) -> Result<Option<Item>, S::Error> {
    if addr + padded::<S>(ITEM_HEADER_LEN) > end {
        return Ok(None);
    }
    let mut chunk = head(flash, addr)?;
    let len = usize::from(u16::from_le_bytes([chunk[0], chunk[1]]));
    let data_end = ITEM_HEADER_LEN + len;
    if chunk[3] != ITEM_TAG || addr + padded::<S>(data_end) > end {
        return Ok(None);
    }
    let (key, seq, crc) = (chunk[2], number(&chunk, 4), number(&chunk, 8));
    // over the first 8 bytes and the data
    let mut digest = CRC.digest();
    digest.update(&chunk[..8]);
    let mut from = ITEM_HEADER_LEN;
    for at in (0..data_end).step_by(CHUNK) {
        let read = (padded::<S>(data_end) as usize - at).min(CHUNK);
        flash.read(addr + at as u32, &mut chunk[..read])?;
        digest.update(&chunk[from..(data_end - at).min(CHUNK)]);
        from = 0;
    }
    Ok((digest.finalize() == crc).then_some(Item {
        key,
        seq,
        addr,
        len,
    }))
}
