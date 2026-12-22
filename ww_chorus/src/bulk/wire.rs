//! What a node reads of a [BulkMessage](super::BulkMessage) and writes of a report, the same bytes as the derived
//! codec without its code.

use super::{BulkError, Crc32, Offer};
use crate::wire::kind;
use wire_weaver::shrink_wrap::{BufReader, BufWriter, Error, tail_bytes::TailBytes};
use ww_si::Fixed;
use ww_version::GlobalTypeId;

/// Discriminants of [BulkMessage](super::BulkMessage).
const ANNOUNCE: u8 = 0;
const CHUNK: u8 = 1;
const QUERY: u8 = 2;
const REPORT: u8 = 3;
const ABORT: u8 = 4;

/// Discriminants of [Progress](super::Progress).
const NOT_HERE: u8 = 0;
const RECEIVING: u8 = 1;
const CHECKING: u8 = 2;
const DONE: u8 = 3;
const FAILED: u8 = 4;

/// A message to a node, with the number of its transfer.
#[derive(Clone, Debug)]
pub(super) struct Heard<'m> {
    pub(super) transfer: u8,
    pub(super) what: What<'m>,
}

#[derive(Clone, Debug)]
pub(super) enum What<'m> {
    Announce { round: u8, offer: Offer<'m> },
    Chunk { index: u32, data: &'m [u8] },
    Query { round: u8 },
    Abort,
}

/// The message in `message`, `None` for one that isn't to a node or doesn't decode.
pub(super) fn read(message: &[u8]) -> Option<Heard<'_>> {
    let mut rd = BufReader::new(message);
    if rd.read_nib_value().ok()? != kind::BULK {
        return None;
    }
    let what = rd.read_nib_value().ok()?;
    let transfer = rd.read_u8().ok()?;
    let what = match what {
        ANNOUNCE => What::Announce {
            round: rd.read_u8().ok()?,
            offer: read_offer(&mut rd).ok()?,
        },
        CHUNK => What::Chunk {
            index: rd.read_unib32().ok()?,
            data: rest(&mut rd).ok()?,
        },
        QUERY => What::Query {
            round: rd.read_u8().ok()?,
        },
        ABORT => What::Abort,
        _ => return None,
    };
    Some(Heard { transfer, what })
}

fn rest<'m>(rd: &mut BufReader<'m>) -> Result<&'m [u8], Error> {
    rd.align_byte();
    rd.read_raw_slice(rd.bytes_left())
}

fn read_offer<'m>(rd: &mut BufReader<'m>) -> Result<Offer<'m>, Error> {
    Ok(Offer {
        chunk_size: Fixed::new(rd.read_u16()?),
        size: Fixed::new(rd.read_u32()?),
        crc: Crc32(rd.read_u32()?),
        trait_gid: GlobalTypeId::new(rd.read_unib32()?),
        about: TailBytes(rest(rd)?),
    })
}

/// A node's [Progress](super::Progress), the chunks it has as words, chunk `next` at bit 0 of the first.
#[derive(Clone, Copy, Debug)]
pub(super) enum Status<'r> {
    NotHere,
    Receiving {
        dropped: u32,
        next: u32,
        window: u32,
        have: &'r [u32],
    },
    Checking,
    Done,
    Failed(BulkError),
}

/// Writes a [BulkMessage::Report](super::BulkMessage::Report) and returns its length. Chunks at the end that have no
/// room in `out` are left out, and so count as missing.
pub(super) fn report(
    out: &mut [u8],
    (transfer, round): (u8, u8),
    status: Status<'_>,
) -> Result<usize, Error> {
    let mut wr = BufWriter::new(out);
    wr.write_nib_masked(kind::BULK)?;
    wr.write_nib_masked(REPORT)?;
    wr.write_u8(transfer)?;
    wr.write_u8(round)?;
    match status {
        Status::NotHere => wr.write_nib_masked(NOT_HERE)?,
        Status::Receiving {
            dropped,
            next,
            window,
            have,
        } => {
            wr.write_nib_masked(RECEIVING)?;
            wr.write_unib32(dropped)?;
            wr.write_unib32(next)?;
            wr.write_unib32(window)?;
            wr.align_byte();
            let bytes = || have.iter().flat_map(|word| word.to_le_bytes());
            let used = bytes().enumerate().filter(|(_, byte)| *byte != 0).last();
            let used = used.map_or(0, |(last, _)| last + 1);
            for byte in bytes().take(used.min(wr.bytes_left())) {
                wr.write_u8(byte)?;
            }
        }
        Status::Checking => wr.write_nib_masked(CHECKING)?,
        Status::Done => wr.write_nib_masked(DONE)?,
        Status::Failed(why) => {
            wr.write_nib_masked(FAILED)?;
            wr.write_nib_masked(discriminant(why))?;
        }
    }
    Ok(wr.finish_no_lens()?.len())
}

/// The discriminant of an error a node tells. One of a newer version never comes from a node's own writer, so it goes
/// out as the storage's.
fn discriminant(error: BulkError) -> u8 {
    match error {
        BulkError::NotForThisNode => 0,
        BulkError::TooBig => 1,
        BulkError::ChunkSize => 2,
        BulkError::Busy => 3,
        BulkError::Write | BulkError::Unknown(_) => 4,
        BulkError::Checksum => 5,
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::ChorusMessage;
    use crate::bulk::{BulkMessage, ChunkCount, ChunkIndex, Progress, RoundSeq, TransferSeq};
    use wire_weaver::shrink_wrap::UNib32;
    use wire_weaver::shrink_wrap::prelude::*;

    fn bytes(message: BulkMessage<'_>) -> Vec<u8> {
        let mut buf = [0; 128];
        ChorusMessage::Bulk(message)
            .to_ww_bytes(&mut buf)
            .unwrap()
            .to_vec()
    }

    #[test]
    fn reads_what_the_derived_codec_writes() {
        let transfer = TransferSeq::new(7);
        let round = RoundSeq::new(200);
        for gid in [5, 300, 70_000] {
            let offer = Offer {
                chunk_size: Fixed::new(128),
                size: Fixed::new(100_001),
                crc: Crc32(0xcbf4_3926),
                trait_gid: GlobalTypeId::new(gid),
                about: TailBytes(&[1, 2, 3]),
            };
            let message = bytes(BulkMessage::Announce {
                transfer,
                round,
                offer,
            });
            let heard = read(&message).unwrap();
            assert_eq!(heard.transfer, 7);
            let What::Announce { round, offer } = heard.what else {
                panic!("not an announcement");
            };
            assert_eq!(round, 200);
            assert_eq!(offer.chunk_size.get(), 128);
            assert_eq!(offer.size.get(), 100_001);
            assert_eq!(offer.crc, Crc32(0xcbf4_3926));
            assert_eq!(offer.trait_gid.id.0, gid);
            assert_eq!(offer.about.0, [1, 2, 3]);
        }
        for number in [0, 7, 8, 63, 64, 511, 512, 4096, 100_000, u32::MAX] {
            let data = [9, 8, 7];
            let message = bytes(BulkMessage::Chunk {
                transfer,
                index: ChunkIndex::new(UNib32(number)),
                data: TailBytes(&data),
            });
            let heard = read(&message).unwrap();
            assert!(
                matches!(heard.what, What::Chunk { index, data: d } if index == number && d == data),
                "{number}: {heard:?}"
            );
        }
        let query = bytes(BulkMessage::Query { transfer, round });
        assert!(matches!(
            read(&query).unwrap().what,
            What::Query { round: 200 }
        ));
        let abort = bytes(BulkMessage::Abort { transfer });
        assert!(matches!(read(&abort).unwrap().what, What::Abort));
    }

    fn check(status: Status<'_>, progress: Progress<'_>) {
        let mut out = [0xff; 64];
        let len = report(&mut out, (7, 200), status).unwrap();
        let derived = bytes(BulkMessage::Report {
            transfer: TransferSeq::new(7),
            round: RoundSeq::new(200),
            progress,
        });
        assert_eq!(out[..len], derived, "{status:?}");
    }

    #[test]
    fn a_report_equals_the_derived_codec() {
        check(Status::NotHere, Progress::NotHere);
        check(Status::Checking, Progress::Checking);
        check(Status::Done, Progress::Done);
        for error in [
            BulkError::NotForThisNode,
            BulkError::TooBig,
            BulkError::ChunkSize,
            BulkError::Busy,
            BulkError::Write,
            BulkError::Checksum,
        ] {
            check(Status::Failed(error), Progress::Failed(error));
        }
        for (dropped, next, have, trimmed) in [
            (0, 0, [0, 0], &[0u8; 0][..]),
            (3, 70, [0x0201, 0], &[1, 2][..]),
            (
                100,
                5000,
                [0, 0x8000_0000],
                &[0, 0, 0, 0, 0, 0, 0, 0x80][..],
            ),
        ] {
            check(
                Status::Receiving {
                    dropped,
                    next,
                    window: 64,
                    have: &have,
                },
                Progress::Receiving {
                    dropped: ChunkCount::new(UNib32(dropped)),
                    next: ChunkIndex::new(UNib32(next)),
                    window: ChunkCount::new(UNib32(64)),
                    have: TailBytes(trimmed),
                },
            );
        }
    }

    #[test]
    fn what_has_no_room_in_a_report_is_left_out() {
        let mut out = [0; 9];
        let status = Status::Receiving {
            dropped: 0,
            next: 1,
            window: 128,
            have: &[u32::MAX - 1; 4],
        };
        let len = report(&mut out, (0, 0), status).unwrap();
        assert_eq!(len, 9);
        let ChorusMessage::Bulk(BulkMessage::Report { progress, .. }) =
            ChorusMessage::from_ww_bytes(&out).unwrap()
        else {
            panic!("not a report");
        };
        assert!(matches!(progress, Progress::Receiving { have, .. } if !have.0.is_empty()));
    }

    #[test]
    fn damaged_messages_are_not_read() {
        let whole = bytes(BulkMessage::Announce {
            transfer: TransferSeq::new(1),
            round: RoundSeq::new(1),
            offer: Offer {
                chunk_size: Fixed::new(64),
                size: Fixed::new(1),
                crc: Crc32(1),
                trait_gid: GlobalTypeId::new(1),
                about: TailBytes(&[]),
            },
        });
        for len in 0..whole.len() {
            assert!(read(&whole[..len]).is_none(), "{len} bytes");
        }
        assert!(read(&whole).is_some());
        assert!(read(&[0xc9, 0, 0]).is_none(), "an unknown message");
        assert!(read(&[0x40, 0, 0]).is_none(), "a sync");
    }
}
