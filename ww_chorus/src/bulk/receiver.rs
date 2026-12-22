//! A node's part in a bulk transfer.

use super::wire::{self, Heard, Status, What};
use super::{BulkError, ChunkCount, ChunkIndex, Crc32, Offer};
use wire_weaver::shrink_wrap::UNib32;
use ww_chorus_api::NodeId;
use ww_si::origins::DeviceMicros;
use ww_si::prefix::One;
use ww_si::units::Byte;
use ww_si::{Fixed, Micros};

/// Words of 32 chunks a [BulkReceiver] keeps account of unless the firmware names another number: 128 chunks in 16
/// bytes.
pub const WINDOW_WORDS_DEFAULT: usize = 4;

/// How long a node keeps a transfer whose sender is silent. Until then it is [BulkError::Busy] for every other offer, and
/// for the same one from another sender.
pub const HOLD: Micros<u64> = Micros::new(10_000_000);

/// What became of a chunk.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Written {
    /// It is written, or in a queue of the writer's own.
    Taken,
    /// There is no room for it now. The node reports it as missing, and it comes again.
    Busy,
    /// The storage failed: the transfer is over for this node ([BulkError::Write]).
    Failed,
}

/// How the check at the end goes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Check {
    /// Chunks are still being written, or the check runs.
    Pending,
    /// All of it is there and right.
    Done,
    /// It isn't, with why: [BulkError::Checksum] or [BulkError::Write].
    Failed(BulkError),
}

/// Where the bytes go: the firmware's flash or RAM.
///
/// No call may wait long. A storage that is slow has a queue of its own, filled here and emptied by a task or an
/// interrupt; while it is full, [write](Self::write) says [Written::Busy] and the sender slows down.
pub trait BulkWriter {
    /// A transfer starts. Refuse what isn't for this node, too big, or comes in chunks the storage can't write.
    ///
    /// Returns how many bytes from the start are already there, 0 for none: a writer that kept the first part of this
    /// very offer over a reboot goes on after it. It counts in whole chunks.
    fn begin(&mut self, offer: &Offer<'_>) -> Result<Fixed<Byte, One, u32>, BulkError>;

    /// Write a chunk at `offset`. Each comes once, in any order within the receiver's window.
    fn write(&mut self, offset: Fixed<Byte, One, u32>, data: &[u8]) -> Written;

    /// Every chunk is taken: finish writing, and compare the checksum of what is in the storage with
    /// [Offer::crc]. Asked again at each of the sender's questions while it is [Check::Pending].
    fn check(&mut self) -> Check;

    /// The transfer ends without a verdict: its sender gave up, or another one starts. What was written is of no use.
    fn abort(&mut self);
}

/// Where a [BulkReceiver] is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ReceiverState {
    /// No transfer.
    Idle,
    /// Chunks come in.
    Receiving {
        /// The first one missing.
        next: ChunkIndex,
        /// How many there are in all.
        chunks: ChunkCount,
    },
    /// Every chunk is here, the writer checks them. Only a question of the sender asks it again, so a node whose sender
    /// left stays here until one comes back.
    Checking,
    /// All of it is written and right.
    Done,
    /// The node didn't take it, or it went wrong.
    Failed(BulkError),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum State {
    Receiving,
    Checking,
    Done,
    Failed(BulkError),
}

/// What makes an offer the same one again.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Identity {
    chunk_size: u16,
    size: u32,
    crc: Crc32,
    trait_gid: u32,
    /// FNV-1a of what the offer says about itself
    about: u32,
}

impl Identity {
    fn of(offer: &Offer<'_>) -> Self {
        Identity {
            chunk_size: offer.chunk_size.get(),
            size: offer.size.get(),
            crc: offer.crc,
            trait_gid: offer.trait_gid.id.0,
            about: offer.about.0.iter().fold(0x811c_9dc5, |hash, byte| {
                (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
            }),
        }
    }
}

/// The transfer a node takes part in.
#[derive(Clone, Copy, Debug)]
struct Transfer {
    from: NodeId,
    number: u8,
    identity: Identity,
    chunks: u32,
    state: State,
    /// Its verdict is in a report: another transfer may take its place
    told: bool,
    /// When its sender was heard last, in µs of the node's clock
    heard: u64,
}

/// A node's side of bulk transfers, one at a time, in a `static` (`const fn new`).
///
/// It keeps account of the next `WORDS × 32` chunks from the first one missing, a bit for each, and hands every
/// chunk to a [BulkWriter] as it comes; no chunk is stored here. Later chunks are ignored: they come again.
///
/// It sends only answers. The transfer outlives its sender: one that comes back with the same [Offer] goes on where it
/// was, from another node once the first was silent for [HOLD]. Until then every other offer gets
/// [BulkError::Busy].
pub struct BulkReceiver<const WORDS: usize = WINDOW_WORDS_DEFAULT> {
    transfer: Option<Transfer>,
    /// The first chunk missing
    next: u32,
    /// The chunks from `next` on that are here, the first at bit 0 of the first word
    have: [u32; WORDS],
    /// Chunks of this transfer the writer had no room for
    dropped: u32,
}

impl<const WORDS: usize> Default for BulkReceiver<WORDS> {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a message on Data1 is one of a bulk transfer, for [BulkReceiver::receive].
pub fn is_bulk(message: &[u8]) -> bool {
    message
        .first()
        .is_some_and(|head| head >> 4 == crate::wire::kind::BULK)
}

impl<const WORDS: usize> BulkReceiver<WORDS> {
    /// How many chunks it keeps account of.
    const WINDOW: u32 = {
        assert!(
            WORDS >= 1 && WORDS <= 1024,
            "a receiver needs 1 to 1024 words of 32 chunks"
        );
        WORDS as u32 * 32
    };

    /// A receiver without a transfer.
    pub const fn new() -> Self {
        BulkReceiver {
            transfer: None,
            next: 0,
            have: [0; WORDS],
            dropped: 0,
        }
    }

    /// Where it is, for a display, or to use what came once it is [ReceiverState::Done].
    pub fn state(&self) -> ReceiverState {
        let Some(transfer) = &self.transfer else {
            return ReceiverState::Idle;
        };
        match transfer.state {
            State::Receiving => ReceiverState::Receiving {
                next: ChunkIndex::new(UNib32(self.next)),
                chunks: ChunkCount::new(UNib32(transfer.chunks)),
            },
            State::Checking => ReceiverState::Checking,
            State::Done => ReceiverState::Done,
            State::Failed(error) => ReceiverState::Failed(error),
        }
    }

    /// Forgets the transfer without telling the writer, once the firmware used what came: the same offer then starts
    /// from the beginning.
    pub fn clear(&mut self) {
        self.transfer = None;
    }

    /// Takes a message of a bulk transfer sent to this node, a group it is in or every node. Returns the report to
    /// send back to `from`, written into `out`.
    ///
    /// A message that doesn't decode does nothing, nor does a chunk of a transfer the node isn't in.
    pub fn receive<'b, W: BulkWriter>(
        &mut self,
        now: DeviceMicros<u64>,
        from: NodeId,
        message: &[u8],
        writer: &mut W,
        out: &'b mut [u8],
    ) -> Option<&'b [u8]> {
        let Heard {
            transfer: number,
            what,
        } = wire::read(message)?;
        let now = now.raw();
        let round = match what {
            What::Announce { round, offer } => {
                if let Err(error) = self.announce(now, (from, number), &offer, writer) {
                    return written(out, (number, round), Status::Failed(error));
                }
                round
            }
            What::Chunk { index, data } => {
                if self.heard(now, from, number) {
                    self.chunk(index, data, writer);
                }
                return None;
            }
            What::Query { round } => {
                if !self.heard(now, from, number) {
                    return written(out, (number, round), Status::NotHere);
                }
                round
            }
            What::Abort => {
                if self.heard(now, from, number) {
                    if self.runs() {
                        writer.abort();
                    }
                    self.transfer = None;
                }
                return None;
            }
        };
        if self.is(State::Checking) {
            self.check(writer);
        }
        self.report((number, round), out)
    }

    /// Whether the message `number` of `from` is of the node's transfer, which is noted as alive.
    fn heard(&mut self, now: u64, from: NodeId, number: u8) -> bool {
        match &mut self.transfer {
            Some(transfer) if transfer.from == from && transfer.number == number => {
                transfer.heard = now;
                true
            }
            _ => false,
        }
    }

    fn is(&self, state: State) -> bool {
        self.transfer
            .is_some_and(|transfer| transfer.state == state)
    }

    fn runs(&self) -> bool {
        self.is(State::Receiving) || self.is(State::Checking)
    }

    fn set(&mut self, state: State) {
        if let Some(transfer) = &mut self.transfer {
            transfer.state = state;
        }
    }

    /// Takes an offer, or goes on with it. An error is for its sender only and leaves the node's transfer alone.
    fn announce<W: BulkWriter>(
        &mut self,
        now: u64,
        (from, number): (NodeId, u8),
        offer: &Offer<'_>,
        writer: &mut W,
    ) -> Result<(), BulkError> {
        let identity = Identity::of(offer);
        let runs = self.runs();
        if let Some(held) = &mut self.transfer {
            let same = held.identity == identity;
            let open = runs || !held.told;
            let alive = now.saturating_sub(held.heard) < HOLD.get();
            // also for its own sender: two transfers of one host would end each other in turns
            if open && alive && !(same && held.from == from) {
                return Err(BulkError::Busy);
            }
            let repeated = held.from == from && held.number == number;
            // a new start tries again what failed, the same one asked again doesn't
            let goes_on = repeated || !matches!(held.state, State::Failed(_));
            if same && goes_on {
                held.from = from;
                held.number = number;
                held.heard = now;
                return Ok(());
            }
            if runs {
                writer.abort();
            }
        }
        self.have = [0; WORDS];
        self.next = 0;
        self.dropped = 0;
        let chunks = offer.chunks();
        let state = match chunks {
            None => State::Failed(BulkError::ChunkSize),
            Some(chunks) => match writer.begin(offer) {
                Err(error) => State::Failed(error),
                Ok(there) if there.get() >= offer.size.get() => {
                    self.next = chunks;
                    State::Checking
                }
                Ok(there) => {
                    self.next = there.get() / u32::from(offer.chunk_size.get());
                    State::Receiving
                }
            },
        };
        self.transfer = Some(Transfer {
            from,
            number,
            identity,
            chunks: chunks.unwrap_or(0),
            state,
            told: false,
            heard: now,
        });
        Ok(())
    }

    fn chunk<W: BulkWriter>(&mut self, index: u32, data: &[u8], writer: &mut W) {
        let Some(transfer) = self.transfer else {
            return;
        };
        if transfer.state != State::Receiving || index >= transfer.chunks {
            return;
        }
        let Some(ahead) = index.checked_sub(self.next).filter(|n| *n < Self::WINDOW) else {
            return;
        };
        let (word, bit) = ((ahead / 32) as usize, 1 << (ahead % 32));
        if self.have[word] & bit != 0 {
            return;
        }
        // `index < chunks`, so the chunk starts within `size`
        let offset = index * u32::from(transfer.identity.chunk_size);
        let len = (transfer.identity.size - offset).min(u32::from(transfer.identity.chunk_size));
        if data.len() != len as usize {
            return;
        }
        match writer.write(Fixed::new(offset), data) {
            Written::Taken => {
                self.have[word] |= bit;
                self.advance();
                if self.next == transfer.chunks {
                    self.set(State::Checking);
                    self.check(writer);
                }
            }
            Written::Busy => self.dropped = self.dropped.saturating_add(1),
            Written::Failed => self.set(State::Failed(BulkError::Write)),
        }
    }

    /// Moves the window on to the first chunk missing.
    fn advance(&mut self) {
        loop {
            let ready = self.have[0].trailing_ones();
            self.next += ready;
            if ready < 32 {
                if ready > 0 {
                    for i in 0..WORDS {
                        let above = self.have.get(i + 1).copied().unwrap_or(0);
                        self.have[i] = (self.have[i] >> ready) | (above << (32 - ready));
                    }
                }
                return;
            }
            self.have.rotate_left(1);
            self.have[WORDS - 1] = 0;
        }
    }

    fn check<W: BulkWriter>(&mut self, writer: &mut W) {
        match writer.check() {
            Check::Pending => {}
            Check::Done => self.set(State::Done),
            Check::Failed(error) => self.set(State::Failed(error)),
        }
    }

    fn report<'b>(&mut self, question: (u8, u8), out: &'b mut [u8]) -> Option<&'b [u8]> {
        let transfer = self.transfer.as_mut()?;
        transfer.told = matches!(transfer.state, State::Done | State::Failed(_));
        let status = match transfer.state {
            State::Receiving => Status::Receiving {
                dropped: self.dropped,
                next: self.next,
                window: Self::WINDOW,
                have: &self.have,
            },
            State::Checking => Status::Checking,
            State::Done => Status::Done,
            State::Failed(error) => Status::Failed(error),
        };
        written(out, question, status)
    }
}

/// The report in `out`, `None` when it doesn't fit: a node with so small a buffer stays silent.
fn written<'b>(out: &'b mut [u8], question: (u8, u8), status: Status<'_>) -> Option<&'b [u8]> {
    let len = wire::report(&mut *out, question, status).ok()?;
    out.get(..len)
}
