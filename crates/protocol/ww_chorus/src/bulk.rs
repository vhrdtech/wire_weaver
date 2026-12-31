//! Bulk transfer (CBUS-7), sans-IO: one sender gives the same bytes to a group, to every node or to one, such as a
//! firmware image to all boards of a kind.
//!
//! [BulkMessage] is what goes over the bus, [BulkReceiver] a node's part. The host's part is
//! `wire_weaver_client::can::bulk`.
//!
//! 1. The sender announces the transfer: an [Offer] says for which trait it is, its size, the size of a chunk and the
//!    checksum of the whole. Every node answers with a [BulkMessage::Report].
//! 2. It sends chunks, as many as the nodes keep account of, and then asks with a [BulkMessage::Query]. Each node
//!    reports the first chunk it misses and which of the next ones it has.
//! 3. It sends again what somebody misses, and goes on. A node that joined late or fell behind has its turn once the
//!    others are done.
//! 4. A node that has everything checks it and reports the verdict.
//!
//! No node sends anything on its own, and every report says all there is to know, so a lost message costs one more
//! question. A sender that stops, or starts again, finds the nodes where it left them: the same [Offer] goes on.

pub(crate) mod wire;

mod receiver;

pub use receiver::{
    BulkReceiver, BulkWriter, Check, HOLD, ReceiverState, WINDOW_WORDS_DEFAULT, Written, is_bulk,
};

use crate::units;
use ww_si::prefix::One;
use ww_si::units::{Byte, Chunk};
use ww_si::{Fixed, Index, Seq};
use ww_version::GlobalTypeId;

#[cfg(feature = "std")]
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::{prelude::*, shrink_wrap::tail_bytes::TailBytes};

/// The number of a transfer, wrapping: its sender takes the next one for each transfer it starts.
pub type TransferSeq = Seq<units::Transfer, u8>;

/// The number of a question to the nodes, wrapping. A report repeats it, so a late one isn't taken for the answer to
/// the next question.
pub type RoundSeq = Seq<units::Round, u8>;

/// A chunk by its position: chunk `i` starts at byte `i × chunk_size`.
pub type ChunkIndex = Index<Chunk, UNib32>;

/// A number of chunks.
pub type ChunkCount = Fixed<Chunk, One, UNib32>;

/// The checksum of everything a transfer carries: CRC-32/ISO-HDLC, the one of zip and Ethernet
/// (`ww_crc::CRC32_ISO_HDLC`).
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq)
)]
pub struct Crc32(pub u32);

/// What a transfer brings, told before its first chunk.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), final_structure)]
pub struct Offer<'i> {
    /// Bytes of each chunk but the last, which has the rest.
    pub chunk_size: Fixed<Byte, One, u16>,
    /// Bytes of the whole.
    pub size: Fixed<Byte, One, u32>,
    /// The checksum of the whole.
    pub crc: Crc32,
    /// What it is for: the id in the `ww_global` ledger of the trait whose nodes take it.
    pub trait_gid: GlobalTypeId,
    /// What that trait wants to know first, serialized as it says: a product id, a version, a signature.
    pub about: TailBytes<'i>,
}

/// One message of a bulk transfer, in a [ChorusMessage::Bulk](crate::ChorusMessage::Bulk).
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), final_structure, ww_repr = nib)]
pub enum BulkMessage<'i> {
    /// Offers a transfer, or goes on with it. Every node it reaches answers with a report.
    Announce {
        /// The transfer.
        transfer: TransferSeq,
        /// The number of this question.
        round: RoundSeq,
        /// What it brings.
        offer: Offer<'i>,
    } = 0,
    /// One chunk. Not answered.
    Chunk {
        /// The transfer.
        transfer: TransferSeq,
        /// Which one.
        index: ChunkIndex,
        /// Its bytes.
        data: TailBytes<'i>,
    } = 1,
    /// Asks every node it reaches for a report.
    Query {
        /// The transfer.
        transfer: TransferSeq,
        /// The number of this question.
        round: RoundSeq,
    } = 2,
    /// A node's answer to an announcement or a query, to the sender alone.
    Report {
        /// The transfer.
        transfer: TransferSeq,
        /// The question's number.
        round: RoundSeq,
        /// How far the node is.
        progress: Progress<'i>,
    } = 3,
    /// The sender gives up: the nodes forget the transfer. Not answered.
    Abort {
        /// The transfer.
        transfer: TransferSeq,
    } = 4,
    /// A message this build doesn't know, with its discriminant: one from a newer version. A node ignores it.
    #[future_version]
    Unknown(u32),
}

/// How far a node is with a transfer.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), final_structure, ww_repr = nib)]
pub enum Progress<'i> {
    /// The node doesn't know the transfer: it joined late, or started again.
    NotHere = 0,
    /// The node takes chunks.
    Receiving {
        /// Chunks its writer had no room for so far, each time one came. They count as missing.
        dropped: ChunkCount,
        /// The first chunk it misses. It has every one before it.
        next: ChunkIndex,
        /// How many chunks from `next` on it keeps account of. It ignores later ones.
        window: ChunkCount,
        /// Which of these it has: chunk `next + i` is bit `i % 8` of byte `i / 8`. Zero bytes at the end are left
        /// out.
        have: TailBytes<'i>,
    } = 1,
    /// The node has every chunk, and writes or checks the last of them.
    Checking = 2,
    /// The verdict: all of it is written, and the checksum is right.
    Done = 3,
    /// The verdict: the node didn't take it, or it went wrong.
    Failed(BulkError) = 4,
    /// A state this build doesn't know, with its discriminant: one from a newer version.
    #[future_version]
    Unknown(u32),
}

/// Why a node has no use for a transfer, or lost it.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    final_structure,
    ww_repr = nib
)]
pub enum BulkError {
    /// The node doesn't serve the trait, or what the offer says about itself is not for this node.
    NotForThisNode = 0,
    /// It is larger than the node's storage for it.
    TooBig = 1,
    /// The node can't write chunks of this size: more than its receive buffer holds, or not a multiple of what its
    /// storage writes at once.
    ChunkSize = 2,
    /// Another transfer runs: a node takes one at a time.
    Busy = 3,
    /// The node's storage failed.
    Write = 4,
    /// The checksum of what was written is wrong.
    Checksum = 5,
    /// An error this build doesn't know, with its discriminant: one from a newer version.
    #[future_version]
    Unknown(u32),
}

impl Offer<'_> {
    /// How many chunks it takes; `None` with a chunk size of 0.
    pub fn chunks(&self) -> Option<u32> {
        let chunk = u32::from(self.chunk_size.get());
        (chunk != 0).then(|| self.size.get().div_ceil(chunk))
    }
}
