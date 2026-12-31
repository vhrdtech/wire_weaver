//! What happened on the bus, also as a `candump -L` log.

use std::fmt;
use std::time::Duration;

use crate::fault::Field;
use crate::frame::{Format, Frame};
use crate::node::NodeKey;

/// Flags SocketCAN sets in the identifier of an error frame (`linux/can/error.h`)
const CAN_ERR_FLAG: u32 = 0x2000_0000;
const CAN_ERR_PROT: u32 = 0x008;
const CAN_ERR_ACK: u32 = 0x020;
const CAN_ERR_BUSOFF: u32 = 0x040;
const CAN_ERR_BUSERROR: u32 = 0x080;
const CAN_ERR_RESTARTED: u32 = 0x100;
/// Flags of a CAN FD frame (`linux/can.h`)
const CANFD_BRS: u8 = 0x01;
const CANFD_ESI: u8 = 0x02;

/// One thing that happened on the bus.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    /// When it ended, since the bus was made.
    pub at: Duration,
    /// What it was.
    pub event: Event,
}

/// What can happen on the bus.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A frame reached its receivers. A frame sent again after [Fault::LastEofBit](crate::Fault::LastEofBit) is there
    /// twice.
    Frame {
        /// The frame.
        frame: Frame,
        /// The node that sent it; the first one when several sent the same bits.
        sender: NodeKey,
        /// The sender was error passive (the ESI bit of CAN FD).
        sender_passive: bool,
    },
    /// An error frame destroyed what was being sent, or followed it.
    Error {
        /// Where in the frame the error was seen.
        field: Field,
    },
    /// This node saw too many errors while sending and left the bus.
    BusOff(NodeKey),
    /// This node is back on the bus.
    Recovered(NodeKey),
}

impl LogEntry {
    /// The line `candump -L` prints for this entry on `interface`.
    pub fn candump<'a>(&'a self, interface: &'a str) -> impl fmt::Display + 'a {
        Candump {
            entry: self,
            interface,
        }
    }
}

struct Candump<'a> {
    entry: &'a LogEntry,
    interface: &'a str,
}

impl fmt::Display for Candump<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at = self.entry.at;
        write!(
            f,
            "({:010}.{:06}) {} ",
            at.as_secs(),
            at.subsec_micros(),
            self.interface
        )?;
        match &self.entry.event {
            Event::Frame {
                frame,
                sender_passive,
                ..
            } => write_frame(f, frame, *sender_passive),
            Event::Error { field: Field::Ack } => {
                write_error(f, CAN_ERR_ACK | CAN_ERR_BUSERROR, Field::Ack)
            }
            Event::Error { field } => write_error(f, CAN_ERR_PROT | CAN_ERR_BUSERROR, *field),
            Event::BusOff(_) => write_controller(f, CAN_ERR_BUSOFF),
            Event::Recovered(_) => write_controller(f, CAN_ERR_RESTARTED),
        }
    }
}

fn write_frame(f: &mut fmt::Formatter<'_>, frame: &Frame, sender_passive: bool) -> fmt::Result {
    let id = frame.id().raw();
    if frame.id().is_extended() {
        write!(f, "{id:08X}#")?;
    } else {
        write!(f, "{id:03X}#")?;
    }
    if let Format::Fd { rate_switch } = frame.format() {
        let brs = if rate_switch { CANFD_BRS } else { 0 };
        let esi = if sender_passive { CANFD_ESI } else { 0 };
        write!(f, "#{:X}", brs | esi)?;
    }
    frame
        .data()
        .iter()
        .try_for_each(|byte| write!(f, "{byte:02X}"))
}

/// An error frame with the place of the error, `data[3]` of SocketCAN's.
fn write_error(f: &mut fmt::Formatter<'_>, class: u32, field: Field) -> fmt::Result {
    let location: u8 = match field {
        Field::Control => 0x0b, // CAN_ERR_PROT_LOC_DLC
        Field::Data => 0x0a,    // CAN_ERR_PROT_LOC_DATA
        Field::Crc => 0x08,     // CAN_ERR_PROT_LOC_CRC_SEQ
        Field::Ack => 0x19,     // CAN_ERR_PROT_LOC_ACK
        Field::Eof => 0x1a,     // CAN_ERR_PROT_LOC_EOF
    };
    write!(
        f,
        "{:08X}#000000{location:02X}00000000",
        CAN_ERR_FLAG | class
    )
}

fn write_controller(f: &mut fmt::Formatter<'_>, class: u32) -> fmt::Result {
    write!(f, "{:08X}#{:016X}", CAN_ERR_FLAG | class, 0)
}
