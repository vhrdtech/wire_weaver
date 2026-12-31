//! `struct can_frame` and `struct canfd_frame` of `linux/can.h` as bytes: the identifier in native byte order with
//! its flags, the length, CAN FD's flags, the data.

use std::io;

use super::super::{CanFormat, CanFrame};

/// The size of `struct can_frame`.
pub(super) const CAN_MTU: usize = 16;
/// The size of `struct canfd_frame`.
pub(super) const CANFD_MTU: usize = 72;

/// Where the data starts in both.
const DATA: usize = 8;
const LEN: usize = 4;
const FD_FLAGS: usize = 5;

const EFF_FLAG: u32 = 0x8000_0000;
const RTR_FLAG: u32 = 0x4000_0000;
const ERR_FLAG: u32 = 0x2000_0000;
const EFF_MASK: u32 = 0x1FFF_FFFF;
const SFF_MASK: u32 = 0x7FF;

const CANFD_BRS: u8 = 0x01;
const CANFD_FDF: u8 = 0x04;

/// An error frame's class of controller problems, and in its data byte 1 the RX overflow.
const ERR_CRTL: u32 = 0x04;
const ERR_CRTL_RX_OVERFLOW: u8 = 0x01;

/// A frame read from the socket.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Received {
    Data(CanFrame),
    /// The controller's receive queue overflowed (an error frame).
    RxOverflow,
    /// A remote frame or any other error frame, which the bus link doesn't take.
    Other,
}

/// The bytes of `frame` and how many of them to write.
pub(super) fn encode(frame: &CanFrame) -> io::Result<([u8; CANFD_MTU], usize)> {
    let mask = if frame.extended { EFF_MASK } else { SFF_MASK };
    if frame.id & !mask != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("CAN identifier {:#x} is too long", frame.id),
        ));
    }
    let id = if frame.extended {
        frame.id | EFF_FLAG
    } else {
        frame.id
    };
    let mut bytes = [0; CANFD_MTU];
    bytes[..LEN].copy_from_slice(&id.to_ne_bytes());
    let data = frame.data();
    bytes[LEN] = u8::try_from(data.len()).expect("at most 64 bytes");
    bytes[DATA..DATA + data.len()].copy_from_slice(data);
    let len = match frame.format() {
        CanFormat::Classic => CAN_MTU,
        CanFormat::Fd { rate_switch } => {
            bytes[FD_FLAGS] = CANFD_FDF | if rate_switch { CANFD_BRS } else { 0 };
            CANFD_MTU
        }
    };
    Ok((bytes, len))
}

/// The frame of `bytes` as one read returned them.
pub(super) fn decode(bytes: &[u8]) -> Received {
    let fd = match bytes.len() {
        CAN_MTU => false,
        CANFD_MTU => true,
        _ => return Received::Other,
    };
    let id = u32::from_ne_bytes(bytes[..LEN].try_into().expect("4 bytes"));
    let len = bytes[LEN];
    if id & ERR_FLAG != 0 {
        let rx_overflow = id & ERR_CRTL != 0 && bytes[DATA + 1] & ERR_CRTL_RX_OVERFLOW != 0;
        return if rx_overflow {
            Received::RxOverflow
        } else {
            Received::Other
        };
    }
    if id & RTR_FLAG != 0 {
        return Received::Other;
    }
    let extended = id & EFF_FLAG != 0;
    let id = id & if extended { EFF_MASK } else { SFF_MASK };
    let Some(data) = bytes.get(DATA..DATA + usize::from(len)) else {
        return Received::Other;
    };
    let frame = if fd {
        let rate_switch = bytes[FD_FLAGS] & CANFD_BRS != 0;
        CanFrame::fd(id, extended, data, rate_switch)
    } else {
        CanFrame::new(id, extended, data)
    };
    frame.map_or(Received::Other, Received::Data)
}

#[cfg(test)]
mod tests {
    use std::mem::{offset_of, size_of};

    use super::*;

    #[test]
    fn layout_is_the_kernels() {
        assert_eq!(size_of::<libc::can_frame>(), CAN_MTU);
        assert_eq!(size_of::<libc::canfd_frame>(), CANFD_MTU);
        assert_eq!(offset_of!(libc::can_frame, can_dlc), LEN);
        assert_eq!(offset_of!(libc::can_frame, data), DATA);
        assert_eq!(offset_of!(libc::canfd_frame, len), LEN);
        assert_eq!(offset_of!(libc::canfd_frame, flags), FD_FLAGS);
        assert_eq!(offset_of!(libc::canfd_frame, data), DATA);
        assert_eq!(EFF_FLAG, libc::CAN_EFF_FLAG);
        assert_eq!(RTR_FLAG, libc::CAN_RTR_FLAG);
        assert_eq!(ERR_FLAG, libc::CAN_ERR_FLAG);
        assert_eq!(EFF_MASK, libc::CAN_EFF_MASK);
        assert_eq!(SFF_MASK, libc::CAN_SFF_MASK);
        assert_eq!(i32::from(CANFD_BRS), libc::CANFD_BRS);
        assert_eq!(i32::from(CANFD_FDF), libc::CANFD_FDF);
        assert_eq!(ERR_CRTL, libc::CAN_ERR_CRTL);
        assert_eq!(
            i32::from(ERR_CRTL_RX_OVERFLOW),
            libc::CAN_ERR_CRTL_RX_OVERFLOW
        );
    }

    #[test]
    fn classic_extended_frame() {
        let frame = CanFrame::new(0x1234_5678, true, &[1, 2, 3]).expect("a classic frame");
        let (bytes, len) = encode(&frame).expect("29 bits");
        assert_eq!(len, CAN_MTU);
        assert_eq!(bytes[..LEN], (0x1234_5678 | EFF_FLAG).to_ne_bytes());
        assert_eq!(bytes[LEN..CAN_MTU], [3, 0, 0, 0, 1, 2, 3, 0, 0, 0, 0, 0]);
        assert_eq!(decode(&bytes[..len]), Received::Data(frame));
    }

    #[test]
    fn fd_frame_with_rate_switch() {
        let data: Vec<u8> = (0..12).collect();
        let frame = CanFrame::fd(0x7FF, false, &data, true).expect("a DLC length");
        let (bytes, len) = encode(&frame).expect("11 bits");
        assert_eq!(len, CANFD_MTU);
        assert_eq!(bytes[..LEN], 0x7FFu32.to_ne_bytes());
        assert_eq!(bytes[LEN..DATA], [12, CANFD_FDF | CANFD_BRS, 0, 0]);
        assert_eq!(bytes[DATA..DATA + 12], data[..]);
        assert_eq!(decode(&bytes[..len]), Received::Data(frame));

        let frame = CanFrame::fd(1, true, &[0; 64], false).expect("a DLC length");
        let (bytes, len) = encode(&frame).expect("29 bits");
        assert_eq!(bytes[FD_FLAGS], CANFD_FDF);
        assert_eq!(decode(&bytes[..len]), Received::Data(frame));
    }

    #[test]
    fn an_identifier_too_long_is_refused() {
        let frame = CanFrame::new(0x800, false, &[]).expect("a classic frame");
        let e = encode(&frame).expect_err("12 bits in a standard identifier");
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn error_and_remote_frames() {
        let mut bytes = [0; CAN_MTU];
        bytes[..LEN].copy_from_slice(&(ERR_FLAG | ERR_CRTL).to_ne_bytes());
        bytes[LEN] = 8;
        bytes[DATA + 1] = ERR_CRTL_RX_OVERFLOW;
        assert_eq!(decode(&bytes), Received::RxOverflow);
        bytes[DATA + 1] = 0x04; // an RX warning
        assert_eq!(decode(&bytes), Received::Other);

        let mut bytes = [0; CAN_MTU];
        bytes[..LEN].copy_from_slice(&(RTR_FLAG | 0x123).to_ne_bytes());
        assert_eq!(decode(&bytes), Received::Other);
        assert_eq!(decode(&bytes[..10]), Received::Other, "a short read");
    }

    #[test]
    fn a_length_no_dlc_stands_for_is_dropped() {
        let mut bytes = [0; CANFD_MTU];
        bytes[LEN] = 9;
        bytes[FD_FLAGS] = CANFD_FDF;
        assert_eq!(decode(&bytes), Received::Other);
        let mut bytes = [0; CAN_MTU];
        bytes[LEN] = 9;
        assert_eq!(decode(&bytes), Received::Other);
    }
}
