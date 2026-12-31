//! CAN identifiers, frames and acceptance filters.

use thiserror::Error;

/// Longest payload of a classic frame, in bytes.
pub const CLASSIC_LEN_MAX: usize = 8;
/// Longest payload of a CAN FD frame, in bytes.
pub const FD_LEN_MAX: usize = 64;

/// Payload lengths a CAN FD frame can have, indexed by its DLC.
const FD_LENS: [usize; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];

const STANDARD_BITS: u32 = 11;
const EXTENDED_BITS: u32 = 29;
/// Bits of an extended identifier sent after the first 11.
const EXTENSION_BITS: u32 = EXTENDED_BITS - STANDARD_BITS;

/// A frame's identifier, 11 or 29 bits.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Id {
    raw: u32,
    extended: bool,
}

impl Id {
    /// An 11-bit identifier, `None` when `raw` has more bits.
    pub const fn standard(raw: u16) -> Option<Self> {
        if raw as u32 >> STANDARD_BITS != 0 {
            return None;
        }
        Some(Self {
            raw: raw as u32,
            extended: false,
        })
    }

    /// A 29-bit identifier, `None` when `raw` has more bits.
    pub const fn extended(raw: u32) -> Option<Self> {
        if raw >> EXTENDED_BITS != 0 {
            return None;
        }
        Some(Self {
            raw,
            extended: true,
        })
    }

    /// The identifier's bits.
    pub const fn raw(self) -> u32 {
        self.raw
    }

    /// Whether this is a 29-bit identifier.
    pub const fn is_extended(self) -> bool {
        self.extended
    }

    /// The bits of the arbitration field in the order they are sent, left aligned. The lowest value wins the bus:
    /// a 0 is dominant.
    pub(crate) const fn arbitration(self) -> u32 {
        if self.extended {
            let base = self.raw >> EXTENSION_BITS;
            let extension = self.raw & ((1 << EXTENSION_BITS) - 1);
            // base, SRR = 1, IDE = 1, extension, RTR = 0
            base << 21 | 0b11 << 19 | extension << 1
        } else {
            // base, RTR = 0, IDE = 0
            self.raw << 21
        }
    }

    /// The first 11 bits sent, and the other 18 of an extended identifier.
    pub(crate) const fn parts(self) -> (u32, Option<u32>) {
        if self.extended {
            let extension = self.raw & ((1 << EXTENSION_BITS) - 1);
            (self.raw >> EXTENSION_BITS, Some(extension))
        } else {
            (self.raw, None)
        }
    }
}

/// Why a [Frame] can't be built.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Error)]
pub enum FrameError {
    /// The payload is longer than the format carries.
    #[error("a payload of {len} bytes is longer than the {max} bytes of this frame format")]
    TooLong {
        /// The payload's length, in bytes.
        len: usize,
        /// The longest payload of the format, in bytes.
        max: usize,
    },
    /// No DLC stands for this length: above 8 bytes, CAN FD has 12, 16, 20, 24, 32, 48 and 64 only.
    #[error("no CAN FD DLC stands for {len} bytes: pad the payload")]
    NoDlc {
        /// The payload's length, in bytes.
        len: usize,
    },
}

/// The frame format.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Format {
    /// Classic CAN, up to 8 bytes.
    Classic,
    /// CAN FD, up to 64 bytes.
    Fd {
        /// The payload is sent at the data phase bit rate (the BRS bit).
        rate_switch: bool,
    },
}

/// A data frame. Remote frames are not simulated.
#[derive(Copy, Clone, PartialEq, Eq)]
pub struct Frame {
    id: Id,
    format: Format,
    len: usize,
    data: [u8; FD_LEN_MAX],
}

impl Frame {
    /// A classic frame.
    ///
    /// # Errors
    ///
    /// [FrameError::TooLong] above [CLASSIC_LEN_MAX] bytes.
    pub fn classic(id: Id, data: &[u8]) -> Result<Self, FrameError> {
        Self::new(id, Format::Classic, data, CLASSIC_LEN_MAX)
    }

    /// A CAN FD frame, its payload at the data phase bit rate when `rate_switch` is set. The payload is sent as it
    /// is: padding up to a length a DLC stands for is the sender's.
    ///
    /// # Errors
    ///
    /// [FrameError::TooLong] above [FD_LEN_MAX] bytes, [FrameError::NoDlc] for a length no DLC stands for.
    pub fn fd(id: Id, data: &[u8], rate_switch: bool) -> Result<Self, FrameError> {
        let frame = Self::new(id, Format::Fd { rate_switch }, data, FD_LEN_MAX)?;
        if !FD_LENS.contains(&data.len()) {
            return Err(FrameError::NoDlc { len: data.len() });
        }
        Ok(frame)
    }

    fn new(id: Id, format: Format, payload: &[u8], max: usize) -> Result<Self, FrameError> {
        let len = payload.len();
        if len > max {
            return Err(FrameError::TooLong { len, max });
        }
        let mut data = [0; FD_LEN_MAX];
        data[..len].copy_from_slice(payload);
        Ok(Self {
            id,
            format,
            len,
            data,
        })
    }

    /// The identifier.
    pub fn id(&self) -> Id {
        self.id
    }

    /// The payload.
    pub fn data(&self) -> &[u8] {
        &self.data[..self.len]
    }

    /// The frame format.
    pub fn format(&self) -> Format {
        self.format
    }

    /// Whether this is a CAN FD frame.
    pub fn is_fd(&self) -> bool {
        matches!(self.format, Format::Fd { .. })
    }

    /// The DLC field.
    pub(crate) fn dlc(&self) -> u32 {
        let dlc = FD_LENS.iter().position(|len| *len == self.len);
        let dlc = dlc.expect("both constructors only take lengths of the table");
        dlc as u32
    }
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Frame")
            .field("id", &format_args!("{:#x}", self.id.raw))
            .field("extended", &self.id.extended)
            .field("format", &self.format)
            .field("data", &format_args!("{:02x?}", self.data()))
            .finish()
    }
}

/// An acceptance filter: the identifiers equal to its own in the bits the mask sets.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    id: Id,
    mask: u32,
}

impl Filter {
    /// Accepts identifiers of `id`'s kind (11 or 29 bits) that equal it in the bits set in `mask`.
    pub const fn new(id: Id, mask: u32) -> Self {
        Self { id, mask }
    }

    /// Whether a frame with this identifier passes.
    pub const fn accepts(&self, id: Id) -> bool {
        self.id.extended == id.extended && (self.id.raw ^ id.raw) & self.mask == 0
    }
}
