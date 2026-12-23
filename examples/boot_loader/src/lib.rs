//! A bootloader that fetches its board's firmware image from a main board: `client = "embedded"` with
//! `use_async = false`, on any packet line of `ww_device`, for example a UART.
//!
//! Nothing here needs an executor, an interrupt or an allocator: [update] runs from `main`, and what the client needs
//! is on its stack.
#![no_std]

use boot_api::{CHUNK_LEN_MAX, ImageCrc};
use ww_device::client::CallError;
use ww_device::client::blocking::{Buffers, Clock, Line};
use ww_si::{Bytes, Millis};

// --8<-- [start:client]
mod main_mcu {
    wire_weaver::ww_codegen!(
        boot_api :: Images for MainMcu,
        client = "embedded", use_async = false,
    );
}
pub use main_mcu::{MESSAGE_LEN, MainMcu, link_config};
// --8<-- [end:client]

/// How long the main board has for one piece.
const READ_TIMEOUT: Millis<u32> = Millis::new(200);
/// How often a call is tried in a row before the update is given up.
const ATTEMPTS_MAX: u8 = 5;

/// The part of the flash the image goes into.
pub trait Slot {
    /// Why it can't be written.
    type Error;

    /// Writes a piece of the image, the one after the piece before. A slot erases what it needs.
    fn write(&mut self, at: Bytes<u32>, piece: &[u8]) -> Result<(), Self::Error>;
}

/// Why an update failed. The image in the slot must not be started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateError<E> {
    /// The main board doesn't answer, or not reliably.
    NoAnswer,
    /// The link ended.
    Disconnected,
    /// The main board has no image for this board, or another API.
    Refused,
    /// The slot can't be written.
    Slot(E),
    /// What arrived has another CRC than the image.
    Corrupt,
}

impl<E, O, D> From<CallError<'_, O, D>> for UpdateError<E> {
    fn from(e: CallError<'_, O, D>) -> Self {
        match e {
            CallError::Timeout => Self::NoAnswer,
            CallError::Disconnected(_) | CallError::NotConnected => Self::Disconnected,
            _ => Self::Refused,
        }
    }
}

// --8<-- [start:update]
/// Fetches the image from the main board on `line` into `slot`.
///
/// `token` gives 64 random bits, other ones after each reset.
///
/// # Errors
///
/// See [UpdateError].
pub fn update<S: Slot>(
    line: impl Line,
    clock: impl Clock,
    token: fn() -> u64,
    slot: &mut S,
) -> Result<Bytes<u32>, UpdateError<S::Error>> {
    // the buffers belong to this function: no pool, no static
    let mut buffers = Buffers::<MESSAGE_LEN>::new();
    let mut main = MainMcu::connect(line, clock, link_config(token), &mut buffers)?;

    let (size, crc) = image(&mut main)?;
    let mut digest = ww_crc::CRC32_ISO_HDLC.digest();
    let mut at = Bytes::new(0);
    let mut attempts = 0;
    while at < size {
        let len = Bytes::new((size - at).get().min(CHUNK_LEN_MAX as u32));
        // `chunk` borrows the receive buffer until the next call
        let chunk = match main
            .read(at, len)
            .with_timeout(READ_TIMEOUT)
            .blocking_call()
        {
            Ok(chunk) => chunk,
            // reading changes nothing, so it is safe to ask again: the client leaves that to the caller
            Err(CallError::Timeout) if attempts < ATTEMPTS_MAX => {
                attempts += 1;
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let piece = chunk.data.as_slice();
        if piece.is_empty() || piece.len() > len.get() as usize {
            return Err(UpdateError::Refused);
        }
        slot.write(at, piece).map_err(UpdateError::Slot)?;
        digest.update(piece);
        at += Bytes::new(piece.len() as u32);
        attempts = 0;
    }
    if ImageCrc(digest.finalize()) != crc {
        return Err(UpdateError::Corrupt);
    }
    Ok(size)
}
// --8<-- [end:update]

/// The length and the CRC of the main board's image.
fn image<L: Line, C: Clock, E>(
    main: &mut MainMcu<'_, L, C>,
) -> Result<(Bytes<u32>, ImageCrc), UpdateError<E>> {
    let mut attempts = 0;
    loop {
        match main.info().blocking_call() {
            Ok(info) => return Ok((info.size, info.crc)),
            Err(CallError::Timeout) if attempts < ATTEMPTS_MAX => attempts += 1,
            Err(e) => return Err(e.into()),
        }
    }
}
