//! The lengths that a bus's schedule counts with (`ww_can_schedule::message`), against real messages in real frames.

use wire_weaver::prelude::{SerializeShrinkWrapOwned, UNib32};
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use ww_can_schedule::message::{frame_len, published_len};
use ww_can_schedule::{BitRate, BitRates, ResourceId};
use ww_chorus::ChorusMessageOwned;
use ww_client_server::ResourceIndex;
use ww_link::Kind;
use ww_version::GlobalTypeId;

use crate::can::{CanFormat, TxFramer};

/// The message that publishes a value of `value_len` bytes, as a node sends it.
fn published(trait_gid: GlobalTypeId, path: &[u32], value_len: usize) -> Vec<u8> {
    let resource = |id: &u32| ResourceIndex::new(UNib32(*id));
    let data = TailBytesOwned(vec![0xa5; value_len]);
    let message = match path {
        [item] => ChorusMessageOwned::Publish {
            trait_gid,
            item: resource(item),
            data,
        },
        _ => ChorusMessageOwned::PublishPath {
            trait_gid,
            path: path.iter().map(resource).collect(),
            data,
        },
    };
    message.to_ww_bytes_owned().expect("a message")
}

#[test]
fn a_schedule_counts_the_bytes_that_are_sent() {
    let nominal = BitRate::new(500_000);
    let data = Some(BitRate::new(2_000_000));
    let classic = (
        CanFormat::Classic,
        BitRates {
            nominal,
            data: None,
        },
    );
    let fd = (
        CanFormat::Fd { rate_switch: true },
        BitRates { nominal, data },
    );
    // ids at both sides of each step of a number's length
    let gids = [0, 7, 8, 63, 64, 517, 4095, 4096].map(GlobalTypeId::new);
    let long_path = [1; 9];
    let paths: [&[u32]; 7] = [&[0], &[7], &[8], &[64], &[3, 0], &[1, 8, 2], &long_path];
    for gid in gids {
        for path in paths {
            let ids: Vec<_> = path.iter().copied().map(ResourceId).collect();
            for value_len in 0..=64 {
                let message = published(gid, path, value_len);
                let case = format!("{gid:?} {path:?}, a value of {value_len} bytes");
                let counted = published_len(gid, &ids, value_len);
                assert_eq!(counted, message.len(), "{case}");
                for (format, rates) in [classic, fd] {
                    let frames = TxFramer::new(format).frames(Kind::Data1 as u8, &message);
                    let frames = frames.expect("frames");
                    let alone = match frames.as_slice() {
                        [(_, frame)] => Some(frame.data().len()),
                        _ => None,
                    };
                    assert_eq!(frame_len(counted, rates), alone, "{case}, {format:?}");
                }
            }
        }
    }
}
