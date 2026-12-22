//! A node's part in a bulk transfer (CBUS-7), message by message.

use wire_weaver::shrink_wrap::{UNib32, prelude::*, tail_bytes::TailBytes};
use ww_chorus::bulk::{
    BulkError, BulkMessage, BulkReceiver, BulkWriter, Check, ChunkIndex, Crc32, HOLD, Offer,
    Progress, ReceiverState, RoundSeq, TransferSeq, Written, is_bulk,
};
use ww_chorus::ww_chorus_api::NodeId;
use ww_chorus::{ChorusMessage, SyncPointIndex, SyncSeq};
use ww_si::origins::DeviceMicros;
use ww_si::prefix::One;
use ww_si::units::Byte;
use ww_si::{Fixed, Seq};
use ww_version::GlobalTypeId;

const HOST: NodeId = NodeId(UNib32(1));
const OTHER: NodeId = NodeId(UNib32(2));
/// Bytes of a chunk
const CHUNK: usize = 8;

/// A RAM writer that does what a test tells it.
#[derive(Default)]
struct Ram {
    bytes: Vec<u8>,
    begun: usize,
    aborted: usize,
    writes: usize,
    /// Bytes `begin` says are there already
    there: u32,
    refuse: Option<BulkError>,
    /// What `write` answers instead of writing
    answer: Option<Written>,
    /// How often `check` is pending
    pending: usize,
    verdict: Option<BulkError>,
}

impl BulkWriter for Ram {
    fn begin(&mut self, offer: &Offer<'_>) -> Result<Fixed<Byte, One, u32>, BulkError> {
        self.begun += 1;
        if let Some(why) = self.refuse {
            return Err(why);
        }
        self.bytes.resize(offer.size.get() as usize, 0);
        Ok(Fixed::new(self.there))
    }

    fn write(&mut self, offset: Fixed<Byte, One, u32>, data: &[u8]) -> Written {
        if let Some(answer) = self.answer {
            return answer;
        }
        self.writes += 1;
        let at = offset.get() as usize;
        self.bytes[at..at + data.len()].copy_from_slice(data);
        Written::Taken
    }

    fn check(&mut self) -> Check {
        if self.pending > 0 {
            self.pending -= 1;
            return Check::Pending;
        }
        self.verdict.map_or(Check::Done, Check::Failed)
    }

    fn abort(&mut self) {
        self.aborted += 1;
    }
}

/// A node and what is sent to it.
struct Board {
    receiver: BulkReceiver<2>,
    ram: Ram,
    now: u64,
}

/// What a report says, with the chunks after `next` that the node has.
#[derive(Debug, PartialEq, Eq)]
enum Said {
    NotHere,
    Receiving {
        dropped: u32,
        next: u32,
        have: Vec<u32>,
    },
    Checking,
    Done,
    Failed(BulkError),
}

fn receiving(next: u32, have: &[u32]) -> Said {
    Said::Receiving {
        dropped: 0,
        next,
        have: have.to_vec(),
    }
}

impl Board {
    fn new() -> Self {
        Board {
            receiver: BulkReceiver::new(),
            ram: Ram::default(),
            now: 0,
        }
    }

    fn take(&mut self, from: NodeId, message: BulkMessage<'_>) -> Option<Vec<u8>> {
        let mut buf = [0; 256];
        let message = ChorusMessage::Bulk(message).to_ww_bytes(&mut buf).unwrap();
        assert!(is_bulk(message));
        let mut out = [0; 64];
        let now = DeviceMicros::from_raw(self.now);
        self.receiver
            .receive(now, from, message, &mut self.ram, &mut out)
            .map(<[u8]>::to_vec)
    }

    /// The report to `message`, of transfer `number` and round `round`.
    fn ask(&mut self, from: NodeId, (number, round): (u8, u8), message: BulkMessage<'_>) -> Said {
        let report = self.take(from, message).expect("a question is answered");
        let ChorusMessage::Bulk(BulkMessage::Report {
            transfer,
            round: of,
            progress,
        }) = ChorusMessage::from_ww_bytes(&report).unwrap()
        else {
            panic!("not a report: {report:02x?}");
        };
        assert_eq!((transfer.get(), of.get()), (number, round));
        match progress {
            Progress::NotHere => Said::NotHere,
            Progress::Receiving {
                dropped,
                next,
                window,
                have,
            } => {
                assert_eq!(window.get(), UNib32(64));
                let next = next.get().0;
                let bit = |i: &u32| {
                    have.0
                        .get(*i as usize / 8)
                        .is_some_and(|b| b >> (i % 8) & 1 == 1)
                };
                Said::Receiving {
                    dropped: dropped.get().0,
                    next,
                    have: (0..64).filter(bit).map(|i| next + i).collect(),
                }
            }
            Progress::Checking => Said::Checking,
            Progress::Done => Said::Done,
            Progress::Failed(error) => Said::Failed(error),
            Progress::Unknown(number) => panic!("unknown progress {number}"),
        }
    }

    fn announce_from(&mut self, from: NodeId, number: u8, data: &[u8]) -> Said {
        let message = BulkMessage::Announce {
            transfer: Seq::new(number),
            round: RoundSeq::new(9),
            offer: offer(data),
        };
        self.ask(from, (number, 9), message)
    }

    fn announce(&mut self, data: &[u8]) -> Said {
        self.announce_from(HOST, 1, data)
    }

    fn query(&mut self) -> Said {
        let message = BulkMessage::Query {
            transfer: TransferSeq::new(1),
            round: RoundSeq::new(4),
        };
        self.ask(HOST, (1, 4), message)
    }

    fn chunk(&mut self, data: &[u8], index: usize) {
        let end = data.len().min((index + 1) * CHUNK);
        self.raw_chunk(index as u32, &data[index * CHUNK..end]);
    }

    fn raw_chunk(&mut self, index: u32, data: &[u8]) {
        let message = BulkMessage::Chunk {
            transfer: TransferSeq::new(1),
            index: ChunkIndex::new(UNib32(index)),
            data: TailBytes(data),
        };
        assert_eq!(self.take(HOST, message), None, "a chunk is not answered");
    }

    fn abort(&mut self, from: NodeId) {
        let transfer = TransferSeq::new(1);
        assert_eq!(self.take(from, BulkMessage::Abort { transfer }), None);
    }
}

fn offer(data: &[u8]) -> Offer<'_> {
    Offer {
        chunk_size: Fixed::new(CHUNK as u16),
        size: Fixed::new(data.len() as u32),
        // the receiver only compares it
        crc: Crc32(data.iter().map(|b| u32::from(*b)).sum()),
        trait_gid: GlobalTypeId::new(500),
        about: TailBytes(&[1, 2]),
    }
}

fn image(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 + i / 256) as u8).collect()
}

#[test]
fn chunks_in_order_give_the_whole() {
    let data = image(100);
    let mut board = Board::new();
    assert_eq!(board.receiver.state(), ReceiverState::Idle);
    assert_eq!(board.announce(&data), receiving(0, &[]));
    for i in 0..13 {
        assert_eq!(board.query(), receiving(i as u32, &[]));
        board.chunk(&data, i);
    }
    assert_eq!(board.query(), Said::Done);
    assert_eq!(board.receiver.state(), ReceiverState::Done);
    assert_eq!(board.ram.bytes, data);
}

#[test]
fn every_order_within_the_window_gives_the_whole() {
    let data = image(64 * CHUNK);
    // 37 has no divisor in common with 64: every chunk once
    let mut board = Board::new();
    board.announce(&data);
    for i in 0..64 {
        board.chunk(&data, (i * 37 + 5) % 64);
    }
    assert_eq!(board.query(), Said::Done);
    assert_eq!(board.ram.writes, 64);
    assert_eq!(board.ram.bytes, data);
}

#[test]
fn a_missing_chunk_holds_the_window_until_it_comes() {
    let data = image(200 * CHUNK);
    let mut board = Board::new();
    board.announce(&data);
    for i in (0..200).filter(|i| *i != 3 && *i != 40) {
        board.chunk(&data, i);
    }
    let have: Vec<u32> = (4..67).filter(|i| *i != 40).collect();
    assert_eq!(board.query(), receiving(3, &have));
    board.chunk(&data, 3);
    let have: Vec<u32> = (41..67).collect();
    assert_eq!(board.query(), receiving(40, &have));
    board.chunk(&data, 40);
    assert_eq!(board.query(), receiving(67, &[]));
    for i in 60..200 {
        board.chunk(&data, i);
    }
    assert_eq!(board.query(), Said::Done);
    assert_eq!(board.ram.writes, 200, "a chunk is written once");
    assert_eq!(board.ram.bytes, data);
}

#[test]
fn a_busy_writer_gets_the_chunk_again() {
    let data = image(4 * CHUNK);
    let mut board = Board::new();
    board.announce(&data);
    board.chunk(&data, 0);
    board.ram.answer = Some(Written::Busy);
    board.chunk(&data, 1);
    board.chunk(&data, 2);
    let dropped = Said::Receiving {
        dropped: 2,
        next: 1,
        have: vec![],
    };
    assert_eq!(board.query(), dropped);
    assert_eq!(board.query(), dropped, "a lost report loses nothing");
    board.ram.answer = None;
    for i in 1..4 {
        board.chunk(&data, i);
    }
    assert_eq!(board.query(), Said::Done);
    assert_eq!(board.ram.bytes, data);
}

#[test]
fn the_check_is_asked_again_until_it_ends() {
    let data = image(CHUNK);
    let mut board = Board::new();
    board.ram.pending = 3;
    board.announce(&data);
    board.chunk(&data, 0);
    assert_eq!(board.receiver.state(), ReceiverState::Checking);
    assert_eq!(board.query(), Said::Checking);
    assert_eq!(board.announce(&data), Said::Checking);
    assert_eq!(board.query(), Said::Done);

    let mut board = Board::new();
    board.ram.verdict = Some(BulkError::Checksum);
    board.announce(&data);
    board.chunk(&data, 0);
    assert_eq!(board.query(), Said::Failed(BulkError::Checksum));
    assert_eq!(board.query(), Said::Failed(BulkError::Checksum));
    assert_eq!(
        board.announce(&data),
        Said::Failed(BulkError::Checksum),
        "the same transfer isn't tried again"
    );
    board.ram.verdict = None;
    assert_eq!(board.announce_from(HOST, 2, &data), receiving(0, &[]));
}

#[test]
fn a_failed_write_ends_it() {
    let data = image(3 * CHUNK);
    let mut board = Board::new();
    board.announce(&data);
    board.ram.answer = Some(Written::Failed);
    board.chunk(&data, 0);
    board.ram.answer = None;
    board.chunk(&data, 1);
    assert_eq!(board.query(), Said::Failed(BulkError::Write));
    assert_eq!(board.ram.writes, 0);
}

#[test]
fn an_offer_the_writer_refuses_gets_its_reason() {
    let data = image(3 * CHUNK);
    let mut board = Board::new();
    board.ram.refuse = Some(BulkError::NotForThisNode);
    assert_eq!(
        board.announce(&data),
        Said::Failed(BulkError::NotForThisNode)
    );
    board.chunk(&data, 0);
    assert_eq!(board.ram.writes, 0);

    let mut board = Board::new();
    let mut none = offer(&data);
    none.chunk_size = Fixed::new(0);
    let message = BulkMessage::Announce {
        transfer: TransferSeq::new(1),
        round: RoundSeq::new(0),
        offer: none,
    };
    let said = board.ask(HOST, (1, 0), message);
    assert_eq!(said, Said::Failed(BulkError::ChunkSize));
    assert_eq!(board.ram.begun, 0);
}

#[test]
fn a_node_that_joins_late_says_so() {
    let data = image(3 * CHUNK);
    let mut board = Board::new();
    board.chunk(&data, 0);
    assert_eq!(board.query(), Said::NotHere);
    assert_eq!(board.announce(&data), receiving(0, &[]));
    board.chunk(&data, 1);
    assert_eq!(board.query(), receiving(0, &[1]));
}

#[test]
fn the_same_offer_goes_on_and_another_starts_over() {
    let data = image(20 * CHUNK);
    let mut board = Board::new();
    board.announce(&data);
    for i in 0..5 {
        board.chunk(&data, i);
    }
    // the sender started again and numbers from elsewhere
    assert_eq!(board.announce_from(HOST, 77, &data), receiving(5, &[]));
    assert_eq!((board.ram.begun, board.ram.aborted), (1, 0));
    assert_eq!(board.query(), Said::NotHere, "the old number is gone");
    let other = image(21 * CHUNK);
    board.now = HOLD.get();
    assert_eq!(board.announce_from(HOST, 77, &other), receiving(0, &[]));
    assert_eq!((board.ram.begun, board.ram.aborted), (2, 1));
}

#[test]
fn a_second_transfer_of_the_same_sender_waits_for_the_first() {
    let (data, other) = (image(2 * CHUNK), image(3 * CHUNK));
    let busy = Said::Failed(BulkError::Busy);
    let mut board = Board::new();
    board.announce(&data);
    board.chunk(&data, 0);
    assert_eq!(board.announce_from(HOST, 2, &other), busy);
    assert_eq!(board.query(), receiving(1, &[]));
    board.chunk(&data, 1);
    assert_eq!(board.receiver.state(), ReceiverState::Done);
    assert_eq!(
        board.announce_from(HOST, 2, &other),
        busy,
        "the first one's sender doesn't know the verdict yet"
    );
    assert_eq!(board.query(), Said::Done);
    assert_eq!(board.ram.begun, 1);
    assert_eq!(board.announce_from(HOST, 2, &other), receiving(0, &[]));
    assert_eq!((board.ram.begun, board.ram.aborted), (2, 0));
}

#[test]
fn offers_that_are_refused_do_not_keep_a_dead_transfer_alive() {
    let (data, other) = (image(2 * CHUNK), image(3 * CHUNK));
    let busy = Said::Failed(BulkError::Busy);
    let mut board = Board::new();
    board.announce(&data);
    board.now = HOLD.get() - 1;
    assert_eq!(board.announce_from(HOST, 2, &other), busy);
    board.now = HOLD.get();
    assert_eq!(board.announce_from(HOST, 2, &other), receiving(0, &[]));
    assert_eq!(board.ram.aborted, 1);
}

#[test]
fn a_writer_that_kept_a_part_over_a_reboot_goes_on_after_it() {
    let data = image(20 * CHUNK);
    let mut board = Board::new();
    board.ram.there = (7 * CHUNK + 3) as u32;
    assert_eq!(board.announce(&data), receiving(7, &[]));
    let mut board = Board::new();
    board.ram.there = data.len() as u32;
    assert_eq!(board.announce(&data), Said::Done);
    assert_eq!(board.ram.writes, 0);
}

#[test]
fn an_empty_transfer_is_done_at_once() {
    let mut board = Board::new();
    assert_eq!(board.announce(&[]), Said::Done);
}

#[test]
fn a_second_sender_waits_until_the_first_is_silent() {
    let data = image(20 * CHUNK);
    let mut board = Board::new();
    board.announce(&data);
    board.chunk(&data, 0);
    board.now = HOLD.get() - 1;
    let busy = Said::Failed(BulkError::Busy);
    assert_eq!(board.announce_from(OTHER, 1, &data), busy);
    // that did not touch the first one's transfer, and a chunk keeps it alive
    board.chunk(&data, 1);
    board.now += HOLD.get() - 1;
    assert_eq!(board.announce_from(OTHER, 1, &data), busy);
    assert_eq!(board.query(), receiving(2, &[]));
    board.now += HOLD.get();
    assert_eq!(board.announce_from(OTHER, 1, &data), receiving(2, &[]));
    assert_eq!(board.query(), Said::NotHere);
    assert_eq!(board.ram.aborted, 0);
}

#[test]
fn an_abort_forgets_the_transfer() {
    let data = image(20 * CHUNK);
    let mut board = Board::new();
    board.announce(&data);
    board.chunk(&data, 0);
    board.abort(OTHER);
    assert_eq!(board.query(), receiving(1, &[]), "not its sender");
    board.abort(HOST);
    assert_eq!(board.receiver.state(), ReceiverState::Idle);
    assert_eq!(board.ram.aborted, 1);
    board.chunk(&data, 1);
    assert_eq!(board.query(), Said::NotHere);
    assert_eq!(board.announce(&data), receiving(0, &[]));
}

#[test]
fn chunks_of_a_wrong_length_or_place_are_ignored() {
    let data = image(3 * CHUNK + 2);
    let mut board = Board::new();
    board.announce(&data);
    board.raw_chunk(0, &data[..CHUNK - 1]);
    board.raw_chunk(0, &data[..CHUNK + 1]);
    board.raw_chunk(3, &data[..CHUNK]);
    board.raw_chunk(4, &data[..CHUNK]);
    board.raw_chunk(u32::MAX, &data[..CHUNK]);
    assert_eq!(board.query(), receiving(0, &[]));
    assert_eq!(board.ram.writes, 0);
    board.chunk(&data, 3);
    assert_eq!(board.query(), receiving(0, &[3]));
}

#[test]
fn other_kinds_are_not_bulk() {
    let sync = ChorusMessage::Sync {
        seq: UNib32(0),
        point: SyncPointIndex::new(UNib32(0)),
        n: SyncSeq::new(0),
    };
    let mut buf = [0; 16];
    assert!(!is_bulk(sync.to_ww_bytes(&mut buf).unwrap()));
    assert!(!is_bulk(&[]));
}
