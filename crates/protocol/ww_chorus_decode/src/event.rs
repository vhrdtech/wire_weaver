//! What a capture says, one [Event] after another, each with a one-line text.

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use ww_link::can::{
    ALL, ALLOCATOR, FIRST_ANONYMOUS, FIRST_GROUP, FIRST_NODE, LAST_ANONYMOUS, LAST_GROUP, LAST_NODE,
};
use ww_link::{Kind, Priority};

use crate::values::hex;

/// Something the capture shows. Its text is one line: the time, the interface and what happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// When its last frame came, by the clock of the capture.
    pub time: Duration,
    /// The interface it came from.
    pub interface: Arc<str>,
    /// What it is.
    pub kind: EventKind,
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} {}", Clock(self.time), self.interface, self.kind)
    }
}

/// What an [Event] is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventKind {
    /// A Chorus message.
    Chorus(Message),
    /// A message of the bus link that isn't Chorus's.
    Link(LinkMessage),
    /// Frames of this sender are missing before its next one: the capture or the bus lost them, or the sender
    /// started again.
    Lost {
        /// The sender.
        from: Address,
        /// The priority level whose count jumped.
        priority: Priority,
    },
    /// A frame came twice, as CAN allows after an error in its last bit. The second one is dropped.
    ///
    /// Only the sender's frame count tells it, which has 6 bits. So it can also be a new frame: the first one of a
    /// sender that started again at the same count, or the next one after exactly 63 lost frames.
    Repeated {
        /// The sender.
        from: Address,
        /// The frame's priority.
        priority: Priority,
    },
    /// A message that can't be put together.
    Broken {
        /// The sender.
        from: Address,
        /// Whom it was for.
        to: Address,
        /// Its priority.
        priority: Priority,
        /// Why.
        why: Broken,
    },
    /// A frame that isn't the bus link's.
    Foreign {
        /// Its identifier.
        id: u32,
        /// Whether the identifier has 29 bits.
        extended: bool,
        /// Its payload.
        data: Vec<u8>,
        /// How it differs.
        why: Foreign,
    },
    /// An error that the interface reports.
    Bus(BusError),
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EventKind::Chorus(message) => message.fmt(f),
            EventKind::Link(message) => message.fmt(f),
            EventKind::Lost { from, .. } => write!(f, "{from}: frames lost before this one"),
            EventKind::Repeated { from, .. } => write!(f, "{from}: repeated frame dropped"),
            EventKind::Broken { from, to, why, .. } => {
                write!(f, "{from} -> {to}: broken message, {why}")
            }
            EventKind::Foreign {
                id,
                extended,
                data,
                why,
            } => {
                let digits = if *extended { 8 } else { 3 };
                write!(f, "foreign frame {id:0digits$X} {}: {why}", hex(data))
            }
            EventKind::Bus(error) => error.fmt(f),
        }
    }
}

/// An address on the bus, a group by its name when the bus API is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Address {
    /// A node, by its node id.
    Node(u8),
    /// A node without a node id, by the pseudo-id it picked, from 0.
    Anonymous(u8),
    /// A group of nodes.
    Group {
        /// Its position in the bus API's list of groups.
        id: u8,
        /// Its name, `leg[0]`.
        name: Option<String>,
    },
    /// The node id allocator.
    Allocator,
    /// Every node.
    All,
    /// A reserved address, which no node uses.
    Reserved(u8),
}

impl Address {
    /// The sender of a frame.
    pub(crate) fn source(address: u8) -> Self {
        match address {
            FIRST_NODE..=LAST_NODE => Address::Node(address),
            FIRST_ANONYMOUS..=LAST_ANONYMOUS => Address::Anonymous(address - FIRST_ANONYMOUS),
            _ => Address::Reserved(address),
        }
    }

    /// Whom a frame is for. `group_name` names a group by its id.
    pub(crate) fn destination(address: u8, group_name: impl Fn(u8) -> Option<String>) -> Self {
        match address {
            FIRST_NODE..=LAST_NODE => Address::Node(address),
            FIRST_GROUP..=LAST_GROUP => {
                let id = address - FIRST_GROUP;
                let name = group_name(id);
                Address::Group { id, name }
            }
            ALLOCATOR => Address::Allocator,
            ALL => Address::All,
            _ => Address::Reserved(address),
        }
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Address::Node(id) => write!(f, "node {id}"),
            Address::Anonymous(id) => write!(f, "anonymous {id}"),
            Address::Group {
                name: Some(name), ..
            } => f.write_str(name),
            Address::Group { id, name: None } => write!(f, "group {id}"),
            Address::Allocator => f.write_str("allocator"),
            Address::All => f.write_str("all"),
            Address::Reserved(address) => write!(f, "address {address}"),
        }
    }
}

/// A Chorus message with its names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// The sender.
    pub from: Address,
    /// Whom it is for.
    pub to: Address,
    /// Its priority.
    pub priority: Priority,
    /// What it does.
    pub action: Action,
    /// The request id of a request that wants a reply, or of a reply.
    pub seq: Option<u32>,
    /// For a request to run later: when.
    pub timed: Option<Timed>,
    /// The role it is about, by its name in the bus API. A reply has it from its request.
    pub role: Option<String>,
    /// The item of the role, `torque` or `#3` for one without a name; the sync point of a sync.
    pub item: Option<String>,
    /// Its value or arguments, a reply's result, or what is wrong. Empty for none.
    pub detail: String,
}

/// When a request is to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timed {
    /// The time on the bus's shared clock, UTC since 1970.
    pub at: Duration,
    /// The id under which nodes answer that they queued the request. A sender that gives the request the same id
    /// leaves the two answers alike: both show as the request's result.
    pub seq: Option<u32>,
}

/// What a Chorus message does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Calls a method.
    Call,
    /// Reads a property.
    Read,
    /// Writes a property.
    Write,
    /// Writes a value of its own to each member of a group.
    WriteEach,
    /// Applies the values staged for a sync point.
    Sync,
    /// Tells everyone an item's value, without a request.
    Publish,
    /// Answers that a request ran.
    Reply,
    /// Answers that a request didn't run, or failed.
    Refuse,
    /// Tells that a node is there and how it is doing.
    Heartbeat,
    /// Tells that a host is there and which roles it has.
    Host,
    /// Tells the bus's shared time.
    TimeSync,
    /// Is part of a bulk transfer.
    Bulk,
    /// Can't be read.
    Unreadable,
}

impl Message {
    /// `joint.torque`, or as much of it as is known.
    fn subject(&self) -> Option<Cow<'_, str>> {
        match (&self.role, &self.item) {
            (Some(role), Some(item)) => Some(Cow::Owned(format!("{role}.{item}"))),
            (Some(name), None) | (None, Some(name)) => Some(Cow::Borrowed(name)),
            (None, None) => None,
        }
    }
}

impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} -> {}: ", self.from, self.to)?;
        if let Some(timed) = &self.timed {
            write!(f, "at {} ", Clock(timed.at))?;
        }
        let subject = self.subject().unwrap_or(Cow::Borrowed("an unknown item"));
        let detail = &self.detail;
        match self.action {
            Action::Call => write!(f, "call {subject}({detail})")?,
            Action::Read => write!(f, "read {subject}")?,
            Action::Write => write!(f, "write {subject} = {detail}")?,
            Action::WriteEach => write!(f, "write each {subject} = {detail}")?,
            Action::Sync => write!(f, "sync {subject}, {detail}")?,
            Action::Publish => write!(f, "publish {subject} = {detail}")?,
            Action::Reply => write!(f, "reply {subject}: {detail}")?,
            Action::Refuse => write!(f, "refuse {subject}: {detail}")?,
            Action::Heartbeat => write!(f, "heartbeat: {detail}")?,
            Action::Host => write!(f, "host: {detail}")?,
            Action::TimeSync => write!(f, "time sync: {detail}")?,
            Action::Bulk => write!(f, "bulk {detail}")?,
            Action::Unreadable => write!(f, "unreadable: {detail}")?,
        }
        if let Some(seq) = self.seq {
            write!(f, ", seq {seq}")?;
        }
        if let Some(seq) = self.timed.and_then(|timed| timed.seq) {
            write!(f, ", queued as seq {seq}")?;
        }
        Ok(())
    }
}

/// A message of the bus link outside Chorus: client-server traffic with one node, or the link's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkMessage {
    /// The sender.
    pub from: Address,
    /// Whom it is for.
    pub to: Address,
    /// Its priority.
    pub priority: Priority,
    /// Its kind, the framer's user kind (`ww_link::Kind`).
    pub kind: u8,
    /// Its payload.
    pub data: Vec<u8>,
}

impl fmt::Display for LinkMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} -> {}: ", self.from, self.to)?;
        match Kind::from_repr(self.kind) {
            Some(Kind::Data0 | Kind::Data2) => f.write_str("client-server message")?,
            Some(kind) => write!(f, "link message {kind:?}")?,
            None => write!(f, "link message of kind {}", self.kind)?,
        }
        write!(f, ", {} bytes", self.data.len())
    }
}

/// Why a message can't be put together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Broken {
    /// Its start isn't in the capture, or got lost.
    NoStart,
    /// Frames in its middle are missing.
    LostFrames,
    /// Its sender began another message before its end.
    Replaced,
    /// Its frames hold more or fewer bytes than its start says, or it is longer than 65535 bytes.
    Length,
    /// Its checksum is wrong.
    Checksum,
    /// A frame of it is malformed.
    BadFrame,
    /// The unfinished messages held too much memory together, and it was the oldest
    /// ([Decoder::with_open_max](crate::Decoder::with_open_max)).
    TooMuchOpen,
    /// The capture ends before it does.
    CaptureEnded,
}

impl fmt::Display for Broken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Broken::NoStart => "its start is missing",
            Broken::LostFrames => "some of its frames are lost",
            Broken::Replaced => "another one began before its end",
            Broken::Length => "its length is wrong",
            Broken::Checksum => "its checksum is wrong",
            Broken::BadFrame => "a frame of it is malformed",
            Broken::TooMuchOpen => "given up, too much was unfinished at once",
            Broken::CaptureEnded => "the capture ends before it does",
        })
    }
}

/// How a frame differs from the bus link's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Foreign {
    /// Its identifier has 11 bits.
    StandardId,
    /// Bit 23 of its identifier says it is another protocol's, such as Cyphal's.
    OtherProtocol,
    /// Its identifier says classic CAN or CAN FD, and it is the other one.
    WrongForm,
    /// It is a remote frame.
    Remote,
    /// The capture has more than [INTERFACES_MAX](crate::INTERFACES_MAX) interfaces, and its own is one too many.
    TooManyInterfaces,
}

impl fmt::Display for Foreign {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Foreign::StandardId => "an 11-bit identifier",
            Foreign::OtherProtocol => "another protocol",
            Foreign::WrongForm => "CAN FD and classic CAN mixed up",
            Foreign::Remote => "a remote frame",
            Foreign::TooManyInterfaces => "too many interfaces to follow",
        })
    }
}

/// An error that an interface reports, as SocketCAN says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusError {
    /// The error class bits, `CAN_ERR_*` of Linux's `can/error.h`.
    pub class: u32,
    /// What says more about the class.
    pub data: Vec<u8>,
}

/// The names of the error class bits, from bit 0.
const ERROR_CLASSES: [&str; 10] = [
    "transmit timeout",
    "lost arbitration",
    "controller problem",
    "protocol violation",
    "transceiver problem",
    "no acknowledgment",
    "bus off",
    "bus error",
    "controller restarted",
    "error counters",
];

impl fmt::Display for BusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("error frame: ")?;
        let mut separator = "";
        for (bit, name) in ERROR_CLASSES.iter().enumerate() {
            if self.class & (1 << bit) != 0 {
                write!(f, "{separator}{name}")?;
                separator = ", ";
            }
        }
        if self.class >> ERROR_CLASSES.len() != 0 || self.class == 0 {
            write!(f, "{separator}class 0x{:X}", self.class)?;
        }
        Ok(())
    }
}

/// A time as `candump -L` writes it, without the leading zeros.
struct Clock(Duration);

impl fmt::Display for Clock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:06}", self.0.as_secs(), self.0.subsec_micros())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let source = |a| Address::source(a).to_string();
        assert_eq!(source(1), "node 1");
        assert_eq!(source(0x3F), "node 63");
        assert_eq!(source(0), "address 0");
        assert_eq!(source(0x40), "address 64");
        assert_eq!(source(0x60), "anonymous 0");
        assert_eq!(source(0x7F), "anonymous 31");
        let name = |id| (id == 0).then(|| "leg[0]".to_owned());
        let destination = |a| Address::destination(a, name).to_string();
        assert_eq!(destination(1), "node 1");
        assert_eq!(destination(0x60), "leg[0]");
        assert_eq!(destination(0x7D), "group 29");
        assert_eq!(destination(0x7E), "allocator");
        assert_eq!(destination(0x7F), "all");
        assert_eq!(destination(0x80), "address 128");
    }

    #[test]
    fn error_frames() {
        let text = |class| {
            BusError {
                class,
                data: vec![],
            }
            .to_string()
        };
        assert_eq!(text(0x40), "error frame: bus off");
        let ack = "error frame: no acknowledgment, bus error";
        assert_eq!(text(0x20 | 0x80), ack);
        assert_eq!(text(0), "error frame: class 0x0");
        assert_eq!(text(0x401), "error frame: transmit timeout, class 0x401");
    }

    #[test]
    fn foreign_frames() {
        let mut kind = EventKind::Foreign {
            id: 0x12,
            extended: false,
            data: vec![0xAB, 1],
            why: Foreign::StandardId,
        };
        let text = "foreign frame 012 0xab01: an 11-bit identifier";
        assert_eq!(kind.to_string(), text);
        if let EventKind::Foreign { extended, data, .. } = &mut kind {
            *extended = true;
            data.clear();
        }
        let event = Event {
            time: Duration::from_micros(1_000_005),
            interface: Arc::from("can0"),
            kind,
        };
        let text = "1.000005 can0 foreign frame 00000012 no data: an 11-bit identifier";
        assert_eq!(event.to_string(), text);
    }
}
