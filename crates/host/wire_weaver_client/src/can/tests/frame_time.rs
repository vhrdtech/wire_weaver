//! [worst_case] and [typical] against the frames `ww_can_sim` lays out bit by bit.

use std::time::Duration;

use ww_can_sim::{BitRate, Bus, BusConfig, Frame, Id, Node, NodeConfig};

use crate::can::frame_time::{typical, worst_case};
use crate::can::{BitRate as WireBitRate, BusBitRates, DLC_LENS};

/// Payload bytes with long runs of equal bits.
const RUNS: [u8; 8] = [0x00, 0xff, 0x0f, 0xf0, 0x3c, 0xc3, 0xe1, 0x1e];
/// The interframe space, in bits.
const INTERFRAME: u32 = 3;

fn rates(nominal: u32, data: Option<u32>) -> BusBitRates {
    BusBitRates {
        nominal: WireBitRate::new(nominal),
        data: data.map(WireBitRate::new),
    }
}

/// A simulated bus with a sender and a receiver.
struct Wire {
    rate: BitRate,
    fd: bool,
    sender: Node,
    receiver: Node,
}

impl Wire {
    fn new(rate: BitRate, data_rate: Option<BitRate>) -> Self {
        let bus = Bus::new(match data_rate {
            Some(data_rate) => BusConfig::fd(rate, data_rate),
            None => BusConfig::classic(rate),
        });
        Wire {
            rate,
            fd: data_rate.is_some(),
            sender: bus.attach(NodeConfig::default()),
            receiver: bus.attach(NodeConfig::default()),
        }
    }

    /// How long the bus takes for a frame and the interframe space after it.
    async fn time(&self, id: Id, data: &[u8]) -> Duration {
        let frame = if self.fd {
            Frame::fd(id, data, true)
        } else {
            Frame::classic(id, data)
        };
        self.sender.send(frame.unwrap()).await.unwrap();
        let received = self.receiver.recv().await;
        received.at - received.started + self.rate.bits(INTERFRAME)
    }
}

fn id(raw: u32, extended: bool) -> Id {
    if extended {
        Id::extended(raw & 0x1fff_ffff).unwrap()
    } else {
        Id::standard((raw & 0x7ff) as u16).unwrap()
    }
}

/// The lengths of a classic frame, or of a CAN FD frame.
fn lengths(fd: bool) -> impl Iterator<Item = usize> {
    DLC_LENS
        .into_iter()
        .map(usize::from)
        .filter(move |len| fd || *len <= 8)
}

/// The same bits in every run (xorshift32).
struct Random(u32);

impl Random {
    fn draw(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
}

#[test]
fn a_classic_frame_takes_its_well_known_bits() {
    let time = |extended, len| worst_case(extended, len, rates(1_000_000, None));
    // 8 bytes: 111 bits with 24 stuff bits, 131 with 29 for a 29-bit identifier, interframe space included
    assert_eq!(time(false, 8), Duration::from_micros(135));
    assert_eq!(time(true, 8), Duration::from_micros(160));
    assert_eq!(time(true, 0), Duration::from_micros(80));
    let slow = worst_case(true, 8, rates(125_000, None));
    assert_eq!(slow, Duration::from_micros(1280));
}

#[test]
fn a_length_without_a_dlc_is_padded() {
    let fd = rates(1_000_000, Some(8_000_000));
    assert_eq!(worst_case(true, 33, fd), worst_case(true, 48, fd));
    assert_eq!(typical(true, 9, fd), typical(true, 12, fd));
    // without a data bit rate, more than 8 bytes are a CAN FD frame at the nominal one
    let slow = worst_case(true, 64, rates(1_000_000, None));
    assert_eq!(
        slow,
        worst_case(true, 64, rates(1_000_000, Some(1_000_000)))
    );
}

#[test]
#[should_panic(expected = "64 bytes at most")]
fn a_frame_holds_64_bytes() {
    worst_case(true, 65, rates(1_000_000, None));
}

#[test]
#[should_panic(expected = "above 0")]
fn a_bit_rate_is_above_zero() {
    worst_case(true, 8, rates(0, None));
}

/// No frame takes longer than the worst case, and `slack` more nominal bits at most.
async fn check_worst_case(wire: Wire, rates: BusBitRates, slack: u32) {
    for extended in [false, true] {
        for len in lengths(wire.fd) {
            let limit = worst_case(extended, len, rates);
            assert!(typical(extended, len, rates) < limit);
            let mut longest = Duration::ZERO;
            for raw in [0, 0x078, 0x0787_8787, 0x1e1e_1e1e, u32::MAX] {
                for first in RUNS {
                    for rest in RUNS {
                        let mut data = vec![rest; len];
                        if let Some(byte) = data.first_mut() {
                            *byte = first;
                        }
                        let time = wire.time(id(raw, extended), &data).await;
                        assert!(
                            time <= limit,
                            "{raw:#x} {data:02x?}: {time:?} is over {limit:?}"
                        );
                        longest = longest.max(time);
                    }
                }
            }
            assert!(
                limit - longest <= wire.rate.bits(slack),
                "{len} bytes, extended {extended}: {limit:?} is far over {longest:?}"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn no_classic_frame_takes_longer_than_the_worst_case() {
    let wire = Wire::new(BitRate::K500, None);
    check_worst_case(wire, rates(500_000, None), 6).await;
}

#[tokio::test(start_paused = true)]
async fn no_fd_frame_takes_longer_than_the_worst_case() {
    let wire = Wire::new(BitRate::M1, Some(BitRate::M5));
    check_worst_case(wire, rates(1_000_000, Some(5_000_000)), 3).await;
}

/// The average of random frames is within a hundredth of the typical time.
async fn check_typical(wire: Wire, rates: BusBitRates, len: usize) {
    const FRAMES: u32 = 400;
    let mut random = Random(0x2545_f491);
    let mut total = Duration::ZERO;
    for _ in 0..FRAMES {
        let data: Vec<u8> = (0..len).map(|_| random.draw().to_be_bytes()[0]).collect();
        total += wire.time(id(random.draw(), true), &data).await;
    }
    let average = total / FRAMES;
    let typical = typical(true, len, rates);
    assert!(
        average.abs_diff(typical) <= typical / 100,
        "{len} bytes: {average:?} on average, not {typical:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn random_classic_frames_take_the_typical_time() {
    let wire = Wire::new(BitRate::M1, None);
    check_typical(wire, rates(1_000_000, None), 8).await;
}

#[tokio::test(start_paused = true)]
async fn random_fd_frames_take_the_typical_time() {
    let wire = Wire::new(BitRate::M1, Some(BitRate::M8));
    check_typical(wire, rates(1_000_000, Some(8_000_000)), 64).await;
}
