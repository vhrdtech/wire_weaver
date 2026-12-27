//! The gs_usb protocol of candleLight and compatible adapters, as Linux's `gs_usb` driver speaks it: vendor control
//! requests that set the adapter up, and `struct gs_host_frame` on the bulk endpoints, little-endian.

use std::fmt;

use super::super::{CanFormat, CanFrame, dlc_len};
use super::{BitRate, ClockRate};

/// Control requests (`bRequest`), the channel in `wValue`, the interface in `wIndex`.
pub(super) mod request {
    pub(crate) const HOST_FORMAT: u8 = 0;
    pub(crate) const BITTIMING: u8 = 1;
    pub(crate) const MODE: u8 = 2;
    pub(crate) const BT_CONST: u8 = 4;
    pub(crate) const DEVICE_CONFIG: u8 = 5;
    pub(crate) const DATA_BITTIMING: u8 = 10;
    pub(crate) const BT_CONST_EXT: u8 = 11;
}

/// What a channel can do (`gs_device_bt_const.feature`) and what a mode turns on (`gs_device_mode.flags`).
pub(super) mod feature {
    pub(crate) const FD: u32 = 1 << 8;
    pub(crate) const REQ_USB_QUIRK_LPC546XX: u32 = 1 << 9;
    pub(crate) const BT_CONST_EXT: u32 = 1 << 10;
}

/// The host format request's value: the host's byte order, which the adapter checks.
pub(super) const HOST_FORMAT_LE: u32 = 0x0000_BEEF;
/// `gs_device_mode.mode`.
pub(super) const MODE_RESET: u32 = 0;
pub(super) const MODE_START: u32 = 1;

/// The echo id of a frame received from the bus; any other is a sent frame coming back once the adapter sent it.
pub(super) const ECHO_ID_RX: u32 = u32::MAX;

/// `gs_host_frame` up to its data.
pub(super) const HEADER_LEN: usize = 12;
/// The longest `gs_host_frame` the adapter sends without hardware timestamps: CAN FD's.
pub(super) const RX_FRAME_LEN_MAX: usize = HEADER_LEN + 64;
/// The longest the host sends: CAN FD's with the quirk byte.
pub(super) const TX_FRAME_LEN_MAX: usize = RX_FRAME_LEN_MAX + 1;

const FLAG_OVERFLOW: u8 = 1 << 0;
const FLAG_FD: u8 = 1 << 1;
const FLAG_BRS: u8 = 1 << 2;

/// `can_id` as Linux's `canid_t` has it.
const EFF_FLAG: u32 = 0x8000_0000;
const RTR_FLAG: u32 = 0x4000_0000;
const ERR_FLAG: u32 = 0x2000_0000;
const EFF_MASK: u32 = 0x1FFF_FFFF;
const SFF_MASK: u32 = 0x7FF;
const ERR_CRTL: u32 = 0x04;
const ERR_CRTL_RX_OVERFLOW: u8 = 0x01;

/// `gs_device_config`: how many channels, the firmware's and hardware's versions.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct DeviceConfig {
    pub(super) channels: u8,
    pub(super) sw_version: u32,
    pub(super) hw_version: u32,
}

impl DeviceConfig {
    pub(super) const LEN: usize = 12;

    pub(super) fn parse(bytes: &[u8]) -> Option<DeviceConfig> {
        let bytes: &[u8; Self::LEN] = bytes.get(..Self::LEN)?.try_into().ok()?;
        Some(DeviceConfig {
            channels: bytes[3].checked_add(1)?,
            sw_version: le(bytes, 4),
            hw_version: le(bytes, 8),
        })
    }
}

/// The range of each part of a bit time, in time quanta of the prescaled clock.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct TimingLimits {
    pub(super) tseg1_min: u32,
    pub(super) tseg1_max: u32,
    pub(super) tseg2_min: u32,
    pub(super) tseg2_max: u32,
    pub(super) sjw_max: u32,
    pub(super) brp_min: u32,
    pub(super) brp_max: u32,
    pub(super) brp_inc: u32,
}

impl TimingLimits {
    fn parse(words: &[u32]) -> Option<TimingLimits> {
        let [
            tseg1_min,
            tseg1_max,
            tseg2_min,
            tseg2_max,
            sjw_max,
            brp_min,
            brp_max,
            brp_inc,
        ] = *words.get(..8)?
        else {
            return None;
        };
        Some(TimingLimits {
            tseg1_min,
            tseg1_max,
            tseg2_min,
            tseg2_max,
            sjw_max,
            brp_min,
            brp_max,
            brp_inc,
        })
    }
}

/// `gs_device_bt_const` (`gs_device_bt_const_extended` with the data phase's limits).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct BitTimingConst {
    pub(super) features: u32,
    pub(super) clock: ClockRate,
    pub(super) nominal: TimingLimits,
    pub(super) data: Option<TimingLimits>,
}

impl BitTimingConst {
    pub(super) const LEN: usize = 40;
    pub(super) const EXT_LEN: usize = 72;

    /// Either form, by its length.
    pub(super) fn parse(bytes: &[u8]) -> Option<BitTimingConst> {
        let words: Vec<u32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|w| u32::from_le_bytes(*w))
            .collect();
        let [features, clock, ..] = words[..] else {
            return None;
        };
        let nominal = TimingLimits::parse(words.get(2..)?)?;
        let data = if bytes.len() >= Self::EXT_LEN {
            Some(TimingLimits::parse(words.get(10..)?)?)
        } else {
            None
        };
        Some(BitTimingConst {
            features,
            clock: ClockRate::new(clock),
            nominal,
            data,
        })
    }
}

/// `gs_device_bittiming`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct BitTiming {
    pub(super) prop_seg: u32,
    pub(super) phase_seg1: u32,
    pub(super) phase_seg2: u32,
    pub(super) sjw: u32,
    pub(super) brp: u32,
}

impl BitTiming {
    pub(super) fn to_bytes(self) -> [u8; 20] {
        let mut bytes = [0; 20];
        let words = [
            self.prop_seg,
            self.phase_seg1,
            self.phase_seg2,
            self.sjw,
            self.brp,
        ];
        for (to, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            to.copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    /// The sample point in tenths of a percent.
    #[cfg(test)]
    pub(super) fn sample_point(self) -> u32 {
        let tseg1 = self.prop_seg + self.phase_seg1;
        1000 * (1 + tseg1) / (1 + tseg1 + self.phase_seg2)
    }
}

/// No bit timing gives a bit rate exactly.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct NoBitTiming {
    pub(super) bit_rate: BitRate,
    pub(super) clock: ClockRate,
}

impl fmt::Display for NoBitTiming {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "no bit timing gives exactly {} bit/s from a {} Hz clock",
            self.bit_rate.get(),
            self.clock.get()
        )
    }
}

impl std::error::Error for NoBitTiming {}

/// The bit timing of `bit_rate` closest to the sample point CiA 301 recommends (Linux's `can_calc_bittiming`: 75 %
/// above 800 kbit/s, 80 % above 500 kbit/s, 87.5 % otherwise), at the smallest prescaler among equals: the most time
/// quanta per bit.
pub(super) fn bit_timing(
    clock: ClockRate,
    bit_rate: BitRate,
    limits: &TimingLimits,
) -> Result<BitTiming, NoBitTiming> {
    let no_timing = NoBitTiming { bit_rate, clock };
    let rate = u64::from(bit_rate.get());
    let target = match bit_rate.get() {
        800_001.. => 750,
        500_001.. => 800,
        _ => 875,
    };
    let mut best: Option<(u32, BitTiming)> = None;
    let mut brp = limits.brp_min.max(1);
    while brp <= limits.brp_max {
        let per_bit = u64::from(brp) * rate;
        if per_bit != 0 && u64::from(clock.get()) % per_bit == 0 {
            let quanta = u32::try_from(u64::from(clock.get()) / per_bit).unwrap_or(u32::MAX);
            if let Some(timing) = split_bit(quanta, brp, target, limits) {
                let error = timing_sample_point(&timing).abs_diff(target);
                if best.as_ref().is_none_or(|(e, _)| error < *e) {
                    best = Some((error, timing));
                }
            }
        }
        let Some(next) = brp.checked_add(limits.brp_inc.max(1)) else {
            break;
        };
        brp = next;
    }
    best.map(|(_, timing)| timing).ok_or(no_timing)
}

fn timing_sample_point(timing: &BitTiming) -> u32 {
    let tseg1 = timing.prop_seg + timing.phase_seg1;
    1000 * (1 + tseg1) / (1 + tseg1 + timing.phase_seg2)
}

/// `quanta` per bit split into the segments, the sample point near `target` tenths of a percent.
fn split_bit(quanta: u32, brp: u32, target: u32, limits: &TimingLimits) -> Option<BitTiming> {
    let segments = quanta.checked_sub(1)?;
    if segments < limits.tseg1_min + limits.tseg2_min
        || segments > limits.tseg1_max + limits.tseg2_max
    {
        return None;
    }
    let tseg2 = (quanta * (1000 - target)).div_ceil(1000);
    let tseg2 = tseg2.clamp(limits.tseg2_min, limits.tseg2_max);
    let tseg1 = segments.checked_sub(tseg2)?;
    let (tseg1, tseg2) = if tseg1 > limits.tseg1_max {
        (limits.tseg1_max, segments - limits.tseg1_max)
    } else if tseg1 < limits.tseg1_min {
        (limits.tseg1_min, segments - limits.tseg1_min)
    } else {
        (tseg1, tseg2)
    };
    if !(limits.tseg2_min..=limits.tseg2_max).contains(&tseg2) {
        return None;
    }
    let prop_seg = tseg1 / 2;
    let phase_seg1 = tseg1 - prop_seg;
    let sjw = phase_seg1.min(tseg2 / 2).max(1).min(limits.sjw_max.max(1));
    Some(BitTiming {
        prop_seg,
        phase_seg1,
        phase_seg2: tseg2,
        sjw,
        brp,
    })
}

/// `gs_device_mode`.
pub(super) fn mode(mode: u32, flags: u32) -> [u8; 8] {
    let mut bytes = [0; 8];
    bytes[..4].copy_from_slice(&mode.to_le_bytes());
    bytes[4..].copy_from_slice(&flags.to_le_bytes());
    bytes
}

/// The size of the `gs_host_frame`s the host sends, as Linux's gs_usb driver picks it.
#[derive(Copy, Clone, Debug, Default)]
pub(super) struct TxLayout {
    /// The adapter has CAN FD: every frame has room for 64 bytes, classic ones too.
    pub(super) fd: bool,
    /// The LPC546xx firmware's extra byte at the end.
    pub(super) quirk: bool,
}

impl TxLayout {
    pub(super) fn of(features: u32) -> TxLayout {
        TxLayout {
            fd: features & feature::FD != 0,
            quirk: features & feature::REQ_USB_QUIRK_LPC546XX != 0,
        }
    }
}

/// The `gs_host_frame` of `frame` on `channel` and its length.
///
/// # Errors
///
/// An identifier longer than its format takes.
pub(super) fn encode(
    frame: &CanFrame,
    echo_id: u32,
    channel: u8,
    layout: TxLayout,
) -> Result<([u8; TX_FRAME_LEN_MAX], usize), String> {
    let mask = if frame.extended { EFF_MASK } else { SFF_MASK };
    if frame.id & !mask != 0 {
        return Err(format!("CAN identifier {:#x} is too long", frame.id));
    }
    let id = if frame.extended {
        frame.id | EFF_FLAG
    } else {
        frame.id
    };
    let mut bytes = [0; TX_FRAME_LEN_MAX];
    bytes[..4].copy_from_slice(&echo_id.to_le_bytes());
    bytes[4..8].copy_from_slice(&id.to_le_bytes());
    bytes[8] = frame.dlc();
    bytes[9] = channel;
    if let CanFormat::Fd { rate_switch } = frame.format() {
        bytes[10] = FLAG_FD | if rate_switch { FLAG_BRS } else { 0 };
    }
    let data = frame.data();
    bytes[HEADER_LEN..HEADER_LEN + data.len()].copy_from_slice(data);
    let data_len = if layout.fd { 64 } else { 8 };
    let len = HEADER_LEN + data_len + usize::from(layout.quirk);
    Ok((bytes, len))
}

/// A `gs_host_frame` from the adapter.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Received {
    /// A frame from the bus.
    Data(CanFrame),
    /// The echo id of a frame the host sent, back once it was on the bus.
    Echo(u32),
    /// The adapter's receive queue overflowed (an error frame).
    RxOverflow,
    /// A remote frame, any other error frame or a malformed one.
    Other,
}

/// The channel that `bytes` belong to, `None` for a transfer that is too short.
pub(super) fn channel_of(bytes: &[u8]) -> Option<u8> {
    bytes.get(..HEADER_LEN).map(|header| header[9])
}

/// The frame of `bytes`, and whether the adapter lost frames of its channel before it (its overflow flag).
pub(super) fn decode(bytes: &[u8]) -> (Received, bool) {
    let Some(header) = bytes.get(..HEADER_LEN) else {
        return (Received::Other, false);
    };
    let flags = header[10];
    let overflow = flags & FLAG_OVERFLOW != 0;
    let echo_id = le(header, 0);
    if echo_id != ECHO_ID_RX {
        return (Received::Echo(echo_id), overflow);
    }
    let id = le(header, 4);
    let data = &bytes[HEADER_LEN..];
    if id & ERR_FLAG != 0 {
        let rx_overflow =
            id & ERR_CRTL != 0 && data.get(1).is_some_and(|b| b & ERR_CRTL_RX_OVERFLOW != 0);
        let received = if rx_overflow {
            Received::RxOverflow
        } else {
            Received::Other
        };
        return (received, overflow);
    }
    if id & RTR_FLAG != 0 {
        return (Received::Other, overflow);
    }
    let fd = flags & FLAG_FD != 0;
    let Some(len) = dlc_len(header[8]).filter(|len| fd || *len <= 8) else {
        return (Received::Other, overflow);
    };
    let Some(data) = data.get(..usize::from(len)) else {
        return (Received::Other, overflow);
    };
    let extended = id & EFF_FLAG != 0;
    let id = id & if extended { EFF_MASK } else { SFF_MASK };
    let frame = if fd {
        CanFrame::fd(id, extended, data, flags & FLAG_BRS != 0)
    } else {
        CanFrame::new(id, extended, data)
    };
    (frame.map_or(Received::Other, Received::Data), overflow)
}

fn le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// candleLight's STM32F072: 48 MHz, Linux's gs_usb driver prints the same limits.
    fn candle_light() -> TimingLimits {
        TimingLimits {
            tseg1_min: 1,
            tseg1_max: 16,
            tseg2_min: 1,
            tseg2_max: 8,
            sjw_max: 4,
            brp_min: 1,
            brp_max: 1024,
            brp_inc: 1,
        }
    }

    const CLOCK: ClockRate = ClockRate::new(48_000_000);

    #[test]
    fn bit_timing_as_the_kernel_computes_it() {
        let timing = bit_timing(CLOCK, BitRate::new(500_000), &candle_light()).expect("exact");
        let expected = BitTiming {
            prop_seg: 6,
            phase_seg1: 7,
            phase_seg2: 2,
            sjw: 1,
            brp: 6,
        };
        assert_eq!(timing, expected);
        assert_eq!(timing.sample_point(), 875);

        let timing = bit_timing(CLOCK, BitRate::new(1_000_000), &candle_light()).expect("exact");
        let expected = BitTiming {
            prop_seg: 5,
            phase_seg1: 6,
            phase_seg2: 4,
            sjw: 2,
            brp: 3,
        };
        assert_eq!(timing, expected);
        assert_eq!(timing.sample_point(), 750);
        assert_eq!(
            timing.to_bytes(),
            [5, 0, 0, 0, 6, 0, 0, 0, 4, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]
        );
    }

    #[test]
    fn a_bit_rate_the_clock_cannot_divide_to() {
        let e = bit_timing(CLOCK, BitRate::new(333_333), &candle_light()).expect_err("no divider");
        assert_eq!(
            e.to_string(),
            "no bit timing gives exactly 333333 bit/s from a 48000000 Hz clock"
        );
    }

    #[test]
    fn device_config_and_bit_timing_limits() {
        let config = [0, 0, 0, 1, 2, 0, 0, 0, 3, 0, 0, 0];
        let expected = DeviceConfig {
            channels: 2,
            sw_version: 2,
            hw_version: 3,
        };
        assert_eq!(DeviceConfig::parse(&config), Some(expected));
        assert_eq!(DeviceConfig::parse(&config[..11]), None);

        let limits = candle_light();
        let nominal = [1, 16, 1, 8, 4, 1, 1024, 1];
        let data = [1, 32, 1, 16, 8, 1, 32, 1];
        let words = [feature::FD | feature::BT_CONST_EXT, 80_000_000]
            .into_iter()
            .chain(nominal)
            .chain(data);
        let bytes: Vec<u8> = words.flat_map(u32::to_le_bytes).collect();
        let short = BitTimingConst::parse(&bytes[..BitTimingConst::LEN]).expect("40 bytes");
        assert_eq!(short.clock, ClockRate::new(80_000_000));
        assert_eq!(short.nominal, limits);
        assert_eq!(short.data, None);
        let extended = BitTimingConst::parse(&bytes).expect("72 bytes");
        assert_eq!(extended.data.map(|d| d.tseg1_max), Some(32));
        assert_eq!(BitTimingConst::parse(&bytes[..39]), None);
    }

    #[test]
    fn a_classic_frame_to_the_adapter() {
        let frame = CanFrame::new(0x1234_5678, true, &[1, 2, 3]).expect("a classic frame");
        let (bytes, len) = encode(&frame, 7, 1, TxLayout::default()).expect("29 bits");
        assert_eq!(len, HEADER_LEN + 8);
        assert_eq!(
            bytes[..len],
            [
                7, 0, 0, 0, 0x78, 0x56, 0x34, 0x92, 3, 1, 0, 0, 1, 2, 3, 0, 0, 0, 0, 0
            ]
        );
        let quirk = TxLayout::of(feature::REQ_USB_QUIRK_LPC546XX);
        let (_, len) = encode(&frame, 7, 1, quirk).expect("29 bits");
        assert_eq!(len, HEADER_LEN + 9, "the LPC546xx quirk byte");
        let (_, len) = encode(&frame, 7, 1, TxLayout::of(feature::FD)).expect("29 bits");
        assert_eq!(
            len, RX_FRAME_LEN_MAX,
            "an FD adapter takes frames of FD size only"
        );

        let frame = CanFrame::new(0x800, false, &[]).expect("a classic frame");
        assert!(
            encode(&frame, 0, 0, TxLayout::default()).is_err(),
            "12 bits in a standard identifier"
        );
    }

    #[test]
    fn an_fd_frame_both_ways() {
        let data: Vec<u8> = (0..12).collect();
        let frame = CanFrame::fd(0x7FF, false, &data, true).expect("a DLC length");
        let (mut bytes, len) = encode(&frame, 0, 0, TxLayout::of(feature::FD)).expect("11 bits");
        assert_eq!(len, RX_FRAME_LEN_MAX);
        assert_eq!(bytes[8..HEADER_LEN], [9, 0, FLAG_FD | FLAG_BRS, 0]);
        assert_eq!(decode(&bytes[..len]), (Received::Echo(0), false));
        bytes[..4].copy_from_slice(&ECHO_ID_RX.to_le_bytes());
        assert_eq!(decode(&bytes[..len]), (Received::Data(frame), false));
    }

    fn received(id: u32, channel: u8, flags: u8, data: &[u8]) -> Vec<u8> {
        let mut bytes = ECHO_ID_RX.to_le_bytes().to_vec();
        bytes.extend(id.to_le_bytes());
        let dlc = u8::try_from(data.len()).expect("a classic length");
        bytes.extend([dlc, channel, flags, 0]);
        bytes.extend(data);
        bytes.resize(HEADER_LEN + 8, 0);
        bytes
    }

    #[test]
    fn frames_from_the_adapter() {
        let bytes = received(0x123, 0, 0, &[0xAA]);
        let frame = CanFrame::new(0x123, false, &[0xAA]).expect("a classic frame");
        assert_eq!(decode(&bytes), (Received::Data(frame), false));
        assert_eq!(channel_of(&bytes), Some(0));
        assert_eq!(channel_of(&received(0x123, 1, 0, &[])), Some(1));
        assert_eq!(channel_of(&bytes[..HEADER_LEN - 1]), None);

        let bytes = received(EFF_FLAG | 5, 0, FLAG_OVERFLOW, &[]);
        let frame = CanFrame::new(5, true, &[]).expect("a classic frame");
        assert_eq!(
            decode(&bytes),
            (Received::Data(frame), true),
            "frames lost before"
        );

        let bytes = received(
            ERR_FLAG | ERR_CRTL,
            0,
            0,
            &[0, ERR_CRTL_RX_OVERFLOW, 0, 0, 0, 0, 0, 0],
        );
        assert_eq!(decode(&bytes), (Received::RxOverflow, false));
        let bytes = received(ERR_FLAG | ERR_CRTL, 0, 0, &[0, 0x04, 0, 0, 0, 0, 0, 0]);
        assert_eq!(decode(&bytes), (Received::Other, false), "an RX warning");
        let bytes = received(RTR_FLAG | 0x10, 0, 0, &[]);
        assert_eq!(decode(&bytes), (Received::Other, false), "a remote frame");

        let mut bytes = received(0x10, 0, 0, &[]);
        bytes[8] = 9;
        assert_eq!(
            decode(&bytes),
            (Received::Other, false),
            "a classic DLC of 12 bytes"
        );
        assert_eq!(
            decode(&bytes[..HEADER_LEN - 1]),
            (Received::Other, false),
            "a short transfer"
        );
        let bytes = received(0x10, 0, 0, &[1; 8]);
        assert_eq!(
            decode(&bytes[..HEADER_LEN + 4]),
            (Received::Other, false),
            "data cut short"
        );
    }
}
