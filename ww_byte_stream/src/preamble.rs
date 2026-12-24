//! The first bytes of a connection, before any `ww_link` message. Frozen: never changed in place, a new layout gets
//! a new [PREAMBLE_VERSION] and the old one stays readable, so any client and any hub can at least exchange what they
//! are.
//!
//! Client to hub, version 1: `| "WWHB" | version: u8 | target: u8 | key_len: u16 LE | key: UTF-8 |`, target 0 is the
//! hub's own API (`key_len` 0), 1 a device by key (`usb:c0de:cafe:<serial>`; empty: the one device a process serves),
//! 2 a service by name (TR-19): one of several APIs a server serves on one listener. A target this reader doesn't
//! know is answered [Status::UnknownTarget].
//!
//! Version 2 (SRV-30) appends a trailer: `| trailer_len: u16 LE | entries |`, each entry `| tag: u8 | len: u8 | value |`.
//! A reader takes the entries it knows and skips the others, a missing entry is unknown; later fields only ever come
//! as new entries, the layout before them never changes. Entries: [TAG_LINK_VERSION] and [TAG_API_MODEL_VERSION], the
//! client's `ww_link` and `ww_client_server` versions, each `| major: u32 LE | minor: u32 LE | patch: u32 LE |`. A
//! hub that doesn't serve them answers [Status::Versions]. [TAG_ADOPT] (CLT-44): `| id: u64 LE |`, the tunnel of a
//! program whose live link the hub adopted ([Preamble::adopt]). [TAG_GENERATIONS] (EVO-23): the client's generation
//! bytes in the order of the link's hello, `| framer | link | shrink_wrap | API model |`; a later client appends
//! more, a reader takes the four it knows. A version 1 preamble (a client from before SRV-30) has no
//! trailer: its versions are unknown. A hub that only reads version 1 answers [Status::PreambleVersion] to version 2,
//! and the client connects again with version 1.
//!
//! Hub to client: `| "WWHB" | version: u8 | status: u8 | hub_version_len: u8 | hub_version: UTF-8 |`. On any status
//! but [Status::Ok] the hub closes the connection after it.

use std::fmt;
use std::io;

use futures_util::io::{AsyncRead, AsyncReadExt};

pub const MAGIC: [u8; 4] = *b"WWHB";
/// Preamble layout this crate writes.
pub const PREAMBLE_VERSION: u8 = 2;
/// Trailer entry: the client's `ww_link` version.
pub const TAG_LINK_VERSION: u8 = 1;
/// Trailer entry: the client's API model (`ww_client_server`) version.
pub const TAG_API_MODEL_VERSION: u8 = 2;
/// Trailer entry: the id of an adopted link (CLT-44), the tunnel goes on with it.
pub const TAG_ADOPT: u8 = 3;
/// Trailer entry: the client's generations (EVO-23), see [Generations].
pub const TAG_GENERATIONS: u8 = 4;
/// Longest trailer accepted.
pub const MAX_TRAILER_LEN: usize = 1024;
/// Longest device key accepted, so that a peer can't make the other side allocate much.
pub const MAX_KEY_LEN: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The hub's own API
    Hub,
    /// A device by its key, empty for the one device a process serves
    Device(String),
    /// One of the APIs a server serves on one listener, by its name (TR-19)
    Service(String),
}

/// A crate version in the preamble's trailer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Version {
            major,
            minor,
            patch,
        }
    }

    /// Whether code built against `self` serves `other` by Cargo's SemVer rule: the same major, or for 0.x the same
    /// minor (0.0.x: the same patch).
    pub fn is_compatible(&self, other: &Version) -> bool {
        match (self.major, other.major) {
            (0, 0) if self.minor == 0 || other.minor == 0 => {
                self.minor == other.minor && self.patch == other.patch
            }
            (0, 0) => self.minor == other.minor,
            (a, b) => a == b,
        }
    }

    fn encode(&self, out: &mut Vec<u8>) {
        for n in [self.major, self.minor, self.patch] {
            out.extend_from_slice(&n.to_le_bytes());
        }
    }

    fn decode(bytes: &[u8]) -> Option<Version> {
        let n = |i: usize| Some(u32::from_le_bytes(bytes.get(i..i + 4)?.try_into().ok()?));
        Some(Version::new(n(0)?, n(4)?, n(8)?))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// A client's generation bytes, one per foundation layer, as in the link's hello (`ww_link::hello::Generations`):
/// each counts only breaks of its layer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Generations {
    pub framer: u8,
    pub link: u8,
    pub shrink_wrap: u8,
    pub api_model: u8,
}

impl Generations {
    fn decode(bytes: &[u8]) -> Option<Generations> {
        let [framer, link, shrink_wrap, api_model, ..] = *bytes else {
            return None;
        };
        Some(Generations {
            framer,
            link,
            shrink_wrap,
            api_model,
        })
    }
}

/// What a client sends first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preamble {
    pub version: u8,
    pub target: Target,
    /// The client's `ww_link` version, None when it didn't say (version 1)
    pub link_version: Option<Version>,
    /// The client's `ww_client_server` version, None when it didn't say (version 1)
    pub api_model_version: Option<Version>,
    /// The tunnel of a program whose live link the hub adopted (CLT-44): the id `Adopt::prepare` answered
    pub adopt: Option<u64>,
    /// The client's generations (EVO-23), None when it didn't say (a client from before them)
    pub generations: Option<Generations>,
}

#[derive(Debug)]
pub enum PreambleError {
    Io(io::Error),
    /// Not a WireWeaver client (or not the start of its connection)
    BadMagic,
    /// A later layout this side can't read: answer [Status::PreambleVersion]
    UnsupportedVersion(u8),
    UnknownTarget(u8),
    KeyTooLong(usize),
    KeyNotUtf8,
    TrailerTooLong(usize),
}

impl Preamble {
    pub fn new(target: Target) -> Self {
        Preamble {
            version: PREAMBLE_VERSION,
            target,
            link_version: None,
            api_model_version: None,
            adopt: None,
            generations: None,
        }
    }

    /// The tunnel of an adopted link (CLT-44), see [Self::adopt].
    pub fn with_adopt(self, id: u64) -> Self {
        Preamble {
            adopt: Some(id),
            ..self
        }
    }

    /// With the client's `ww_link` and `ww_client_server` versions in the trailer.
    pub fn with_versions(self, link: Version, api_model: Version) -> Self {
        Preamble {
            link_version: Some(link),
            api_model_version: Some(api_model),
            ..self
        }
    }

    /// With the client's generations in the trailer (EVO-23).
    pub fn with_generations(self, generations: Generations) -> Self {
        Preamble {
            generations: Some(generations),
            ..self
        }
    }

    /// The same as version 1, for a hub that doesn't read version 2: without the trailer.
    pub fn v1(self) -> Self {
        Preamble {
            version: 1,
            link_version: None,
            api_model_version: None,
            adopt: None,
            generations: None,
            ..self
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let (kind, key) = match &self.target {
            Target::Hub => (0u8, ""),
            Target::Device(key) => (1u8, key.as_str()),
            Target::Service(name) => (2u8, name.as_str()),
        };
        let key = &key.as_bytes()[..key.len().min(MAX_KEY_LEN)];
        let mut bytes = Vec::with_capacity(8 + key.len());
        bytes.extend_from_slice(&MAGIC);
        bytes.push(self.version);
        bytes.push(kind);
        bytes.extend_from_slice(&(key.len() as u16).to_le_bytes());
        bytes.extend_from_slice(key);
        if self.version >= 2 {
            let mut trailer = vec![];
            for (tag, v) in [
                (TAG_LINK_VERSION, self.link_version),
                (TAG_API_MODEL_VERSION, self.api_model_version),
            ] {
                if let Some(v) = v {
                    trailer.extend_from_slice(&[tag, 12]);
                    v.encode(&mut trailer);
                }
            }
            if let Some(id) = self.adopt {
                trailer.extend_from_slice(&[TAG_ADOPT, 8]);
                trailer.extend_from_slice(&id.to_le_bytes());
            }
            if let Some(g) = self.generations {
                trailer.extend_from_slice(&[
                    TAG_GENERATIONS,
                    4,
                    g.framer,
                    g.link,
                    g.shrink_wrap,
                    g.api_model,
                ]);
            }
            bytes.extend_from_slice(&(trailer.len() as u16).to_le_bytes());
            bytes.extend_from_slice(&trailer);
        }
        bytes
    }

    /// Reads a preamble, the caller bounds the time it may take (a peer that sends nothing).
    pub async fn read<R: AsyncRead + Unpin>(r: &mut R) -> Result<Preamble, PreambleError> {
        let mut head = [0u8; 6];
        r.read_exact(&mut head).await.map_err(PreambleError::Io)?;
        if head[..4] != MAGIC {
            return Err(PreambleError::BadMagic);
        }
        let version = head[4];
        if !(1..=PREAMBLE_VERSION).contains(&version) {
            return Err(PreambleError::UnsupportedVersion(version));
        }
        let kind = head[5];
        let mut len = [0u8; 2];
        r.read_exact(&mut len).await.map_err(PreambleError::Io)?;
        let len = u16::from_le_bytes(len) as usize;
        if len > MAX_KEY_LEN {
            return Err(PreambleError::KeyTooLong(len));
        }
        let mut key = vec![0u8; len];
        r.read_exact(&mut key).await.map_err(PreambleError::Io)?;
        let key = String::from_utf8(key).map_err(|_| PreambleError::KeyNotUtf8)?;
        let target = match kind {
            0 => Target::Hub,
            1 => Target::Device(key),
            2 => Target::Service(key),
            k => return Err(PreambleError::UnknownTarget(k)),
        };
        let mut preamble = Preamble {
            version,
            target,
            link_version: None,
            api_model_version: None,
            adopt: None,
            generations: None,
        };
        if version >= 2 {
            let mut len = [0u8; 2];
            r.read_exact(&mut len).await.map_err(PreambleError::Io)?;
            let len = u16::from_le_bytes(len) as usize;
            if len > MAX_TRAILER_LEN {
                return Err(PreambleError::TrailerTooLong(len));
            }
            let mut trailer = vec![0u8; len];
            r.read_exact(&mut trailer)
                .await
                .map_err(PreambleError::Io)?;
            let mut rest = &trailer[..];
            while let [tag, len, after @ ..] = rest {
                let Some(value) = after.get(..*len as usize) else {
                    break;
                };
                match *tag {
                    TAG_LINK_VERSION => preamble.link_version = Version::decode(value),
                    TAG_API_MODEL_VERSION => preamble.api_model_version = Version::decode(value),
                    TAG_ADOPT => {
                        preamble.adopt = value.try_into().ok().map(u64::from_le_bytes);
                    }
                    TAG_GENERATIONS => preamble.generations = Generations::decode(value),
                    // from a later client: skipped
                    _ => {}
                }
                rest = &after[*len as usize..];
            }
        }
        Ok(preamble)
    }
}

/// `DisconnectReason::Other(DISCONNECT_LENT)`: the hub closes a device's tunnels with it when it lends the device to
/// a program outside the hub (`ww hub lend`, SRV-32). Until the device is returned, a new tunnel to it is answered
/// [Status::Lent].
pub const DISCONNECT_LENT: u8 = 1;

/// `DisconnectReason::Other(DISCONNECT_MOVED)`: the hub closes a device's tunnels with it when the program behind them
/// moves the device into its own process (`ww_hub_api::Claims::give`, CLT-97). The hub has closed the device by
/// then, so the program opens it directly at once.
pub const DISCONNECT_MOVED: u8 = 2;

/// `DisconnectReason::Other(DISCONNECT_OVERRUN)`: the hub closes a device's tunnels with it when the device sent more
/// than the hub keeps, and lost its link for it (SRV-113).
pub const DISCONNECT_OVERRUN: u8 = 3;

/// The hub's answer to a [Preamble].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// No device with this key
    UnknownDevice,
    /// Another program holds the device directly
    HeldElsewhere,
    /// The client's preamble version is not served
    PreambleVersion,
    /// The client's `ww_link` / API model versions are not served by this hub's build
    Versions,
    /// The device is lent to a program outside the hub (`ww hub lend`, SRV-32): try again after it is returned
    Lent,
    /// The target's kind (the preamble's target byte) is not one this server serves
    UnknownTarget,
    /// No service of that name on this listener (TR-19)
    UnknownService,
    /// The server's queue of connections waiting to be served is full: try again later
    Busy,
    /// A status this side doesn't know (from a later hub)
    Other(u8),
}

impl Status {
    pub fn to_u8(self) -> u8 {
        match self {
            Status::Ok => 0,
            Status::UnknownDevice => 1,
            Status::HeldElsewhere => 2,
            Status::PreambleVersion => 3,
            Status::Versions => 4,
            Status::Lent => 5,
            Status::UnknownTarget => 6,
            Status::UnknownService => 7,
            Status::Busy => 8,
            Status::Other(s) => s,
        }
    }

    pub fn from_u8(s: u8) -> Self {
        match s {
            0 => Status::Ok,
            1 => Status::UnknownDevice,
            2 => Status::HeldElsewhere,
            3 => Status::PreambleVersion,
            4 => Status::Versions,
            5 => Status::Lent,
            6 => Status::UnknownTarget,
            7 => Status::UnknownService,
            8 => Status::Busy,
            s => Status::Other(s),
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Status::Ok => write!(f, "ok"),
            Status::UnknownDevice => write!(f, "no such device"),
            Status::HeldElsewhere => write!(f, "the device is held by another program"),
            Status::PreambleVersion => write!(f, "preamble version not served"),
            Status::Versions => write!(
                f,
                "this program's WireWeaver versions or generations are not served"
            ),
            Status::Lent => write!(f, "the device is lent to another program"),
            Status::UnknownTarget => write!(f, "the server doesn't serve this kind of target"),
            Status::UnknownService => write!(f, "no such service"),
            Status::Busy => write!(f, "the server takes no more connections now"),
            Status::Other(s) => write!(f, "status {s}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub version: u8,
    pub status: Status,
    /// Version of the hub (or whatever serves the socket), for messages and the handover decision
    pub hub_version: String,
}

#[derive(Debug)]
pub enum AnswerError {
    Io(io::Error),
    BadMagic,
    NotUtf8,
}

impl fmt::Display for PreambleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PreambleError::Io(e) => write!(f, "{e}"),
            PreambleError::BadMagic => write!(f, "not a WireWeaver connection"),
            PreambleError::UnsupportedVersion(v) => write!(f, "preamble version {v} not served"),
            PreambleError::UnknownTarget(t) => write!(f, "unknown target {t}"),
            PreambleError::KeyTooLong(l) => write!(f, "device key of {l} bytes"),
            PreambleError::KeyNotUtf8 => write!(f, "device key is not UTF-8"),
            PreambleError::TrailerTooLong(l) => write!(f, "preamble trailer of {l} bytes"),
        }
    }
}

impl fmt::Display for AnswerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AnswerError::Io(e) => write!(f, "{e}"),
            AnswerError::BadMagic => write!(f, "the other side is not a WireWeaver hub or device"),
            AnswerError::NotUtf8 => write!(f, "hub version is not UTF-8"),
        }
    }
}

impl std::error::Error for PreambleError {}
impl std::error::Error for AnswerError {}

impl Answer {
    pub fn new(status: Status, hub_version: &str) -> Self {
        Answer {
            version: PREAMBLE_VERSION,
            status,
            hub_version: hub_version.to_string(),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let v = &self.hub_version.as_bytes()[..self.hub_version.len().min(u8::MAX as usize)];
        let mut bytes = Vec::with_capacity(7 + v.len());
        bytes.extend_from_slice(&MAGIC);
        bytes.push(self.version);
        bytes.push(self.status.to_u8());
        bytes.push(v.len() as u8);
        bytes.extend_from_slice(v);
        bytes
    }

    /// The answer at the start of `bytes` and its length, without IO: `None` while `bytes` holds only part of it. A
    /// reader that must not lose what it read when its wait is dropped keeps the bytes itself and calls this.
    ///
    /// # Errors
    ///
    /// [AnswerError::BadMagic] or [AnswerError::NotUtf8]: the other side is not a WireWeaver server.
    pub fn parse(bytes: &[u8]) -> Result<Option<(Answer, usize)>, AnswerError> {
        let Some(head) = bytes.get(..7) else {
            if !MAGIC.starts_with(&bytes[..bytes.len().min(4)]) {
                return Err(AnswerError::BadMagic);
            }
            return Ok(None);
        };
        if head[..4] != MAGIC {
            return Err(AnswerError::BadMagic);
        }
        let len = 7 + usize::from(head[6]);
        let Some(v) = bytes.get(7..len) else {
            return Ok(None);
        };
        let answer = Answer {
            version: head[4],
            status: Status::from_u8(head[5]),
            hub_version: String::from_utf8(v.to_vec()).map_err(|_| AnswerError::NotUtf8)?,
        };
        Ok(Some((answer, len)))
    }

    /// Reads an answer of any preamble version: the layout up to the hub version stays the same in every one.
    pub async fn read<R: AsyncRead + Unpin>(r: &mut R) -> Result<Answer, AnswerError> {
        let mut head = [0u8; 7];
        r.read_exact(&mut head).await.map_err(AnswerError::Io)?;
        if head[..4] != MAGIC {
            return Err(AnswerError::BadMagic);
        }
        let mut v = vec![0u8; head[6] as usize];
        r.read_exact(&mut v).await.map_err(AnswerError::Io)?;
        Ok(Answer {
            version: head[4],
            status: Status::from_u8(head[5]),
            hub_version: String::from_utf8(v).map_err(|_| AnswerError::NotUtf8)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_parses_in_pieces() {
        let answer = Answer::new(Status::Ok, "0.5.1");
        let mut bytes = answer.encode();
        let len = bytes.len();
        for end in 0..len {
            assert!(
                Answer::parse(&bytes[..end]).unwrap().is_none(),
                "{end} bytes"
            );
        }
        bytes.extend_from_slice(&[9, 9]);
        let (parsed, used) = Answer::parse(&bytes).unwrap().unwrap();
        assert_eq!((parsed, used), (answer, len));
        assert!(matches!(
            Answer::parse(b"HTTP/1.1"),
            Err(AnswerError::BadMagic)
        ));
        assert!(matches!(Answer::parse(b"HT"), Err(AnswerError::BadMagic)));
    }

    #[tokio::test]
    async fn preamble_bytes_and_round_trip() {
        let p = Preamble::new(Target::Device("usb:c0de:cafe:42".into()));
        let bytes = p.encode();
        // no versions given: an empty trailer
        assert_eq!(&bytes[..8], b"WWHB\x02\x01\x10\x00");
        assert_eq!(&bytes[24..], b"\x00\x00");
        assert_eq!(Preamble::read(&mut &bytes[..]).await.unwrap(), p);
        let hub = Preamble::new(Target::Hub).encode();
        assert_eq!(hub, b"WWHB\x02\x00\x00\x00\x00\x00");
        assert_eq!(
            Preamble::read(&mut &hub[..]).await.unwrap().target,
            Target::Hub
        );
    }

    /// The frozen bytes of a version 2 preamble with both versions, and version 1 as clients before SRV-30 send it.
    #[tokio::test]
    async fn trailer_bytes_and_version_1() {
        let p =
            Preamble::new(Target::Hub).with_versions(Version::new(0, 5, 1), Version::new(0, 2, 0));
        let bytes = p.encode();
        assert_eq!(
            bytes,
            b"WWHB\x02\x00\x00\x00\x1c\x00\
              \x01\x0c\x00\x00\x00\x00\x05\x00\x00\x00\x01\x00\x00\x00\
              \x02\x0c\x00\x00\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00"
        );
        assert_eq!(Preamble::read(&mut &bytes[..]).await.unwrap(), p);
        let v1 = p.clone().v1().encode();
        assert_eq!(v1, b"WWHB\x01\x00\x00\x00");
        let read = Preamble::read(&mut &v1[..]).await.unwrap();
        assert_eq!((read.version, read.link_version), (1, None));
    }

    /// A service by name (TR-19): target 2, the name where a device's key goes; an unknown target is an error the
    /// server answers with a status.
    #[tokio::test]
    async fn service_target() {
        let p = Preamble::new(Target::Service("tasks".into()));
        let bytes = p.encode();
        assert_eq!(bytes, b"WWHB\x02\x02\x05\x00tasks\x00\x00");
        assert_eq!(Preamble::read(&mut &bytes[..]).await.unwrap(), p);
        let unknown = b"WWHB\x02\x09\x00\x00\x00\x00";
        assert!(matches!(
            Preamble::read(&mut &unknown[..]).await,
            Err(PreambleError::UnknownTarget(9))
        ));
        for status in [Status::UnknownTarget, Status::UnknownService, Status::Busy] {
            assert_eq!(Status::from_u8(status.to_u8()), status);
        }
    }

    /// An adopted link's tunnel (CLT-44) says its id in the trailer; a hub before it skips the entry.
    #[tokio::test]
    async fn adopt_entry() {
        let p = Preamble::new(Target::Device("k".into())).with_adopt(0x0102_0304_0506_0708);
        let bytes = p.encode();
        assert_eq!(
            bytes,
            b"WWHB\x02\x01\x01\x00k\x0a\x00\x03\x08\x08\x07\x06\x05\x04\x03\x02\x01"
        );
        assert_eq!(Preamble::read(&mut &bytes[..]).await.unwrap(), p);
    }

    /// Entries a reader doesn't know are skipped, a missing one is unknown, and what follows the preamble stays.
    #[tokio::test]
    async fn trailer_skips_later_entries() {
        let mut bytes = b"WWHB\x02\x01\x01\x00k".to_vec();
        let mut trailer = vec![9, 3, 0xaa, 0xbb, 0xcc, TAG_API_MODEL_VERSION, 12];
        Version::new(1, 2, 3).encode(&mut trailer);
        bytes.extend_from_slice(&(trailer.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&trailer);
        bytes.extend_from_slice(b"link");
        let mut r = &bytes[..];
        let p = Preamble::read(&mut r).await.unwrap();
        assert_eq!(p.target, Target::Device("k".into()));
        assert_eq!(p.link_version, None);
        assert_eq!(p.api_model_version, Some(Version::new(1, 2, 3)));
        assert_eq!(r, b"link");
    }

    /// The generations entry (EVO-23), and a later client's longer one: the first four are read.
    #[tokio::test]
    async fn generations_entry() {
        let g = Generations {
            framer: 1,
            link: 2,
            shrink_wrap: 3,
            api_model: 4,
        };
        let p = Preamble::new(Target::Hub).with_generations(g);
        let bytes = p.encode();
        assert_eq!(
            bytes,
            b"WWHB\x02\x00\x00\x00\x06\x00\x04\x04\x01\x02\x03\x04"
        );
        assert_eq!(Preamble::read(&mut &bytes[..]).await.unwrap(), p);
        let later = b"WWHB\x02\x00\x00\x00\x07\x00\x04\x05\x01\x02\x03\x04\x09";
        let read = Preamble::read(&mut &later[..]).await.unwrap();
        assert_eq!(read.generations, Some(g));
        // too short to be one: unknown
        let short = b"WWHB\x02\x00\x00\x00\x05\x00\x04\x03\x01\x02\x03";
        let read = Preamble::read(&mut &short[..]).await.unwrap();
        assert_eq!(read.generations, None);
        assert_eq!(p.v1().generations, None);
    }

    #[test]
    fn semver_compatibility() {
        let v = Version::new;
        assert!(v(0, 5, 1).is_compatible(&v(0, 5, 0)));
        assert!(!v(0, 5, 1).is_compatible(&v(0, 4, 9)));
        assert!(v(1, 2, 0).is_compatible(&v(1, 0, 0)));
        assert!(!v(2, 0, 0).is_compatible(&v(1, 9, 0)));
        assert!(!v(0, 0, 1).is_compatible(&v(0, 0, 2)));
    }

    #[tokio::test]
    async fn bad_preambles() {
        assert!(matches!(
            Preamble::read(&mut &b"GET / HTTP/1.1"[..]).await,
            Err(PreambleError::BadMagic)
        ));
        assert!(matches!(
            Preamble::read(&mut &b"WWHB\x03\x00\x00\x00"[..]).await,
            Err(PreambleError::UnsupportedVersion(3))
        ));
        assert!(matches!(
            Preamble::read(&mut &b"WWHB\x01\x01\xff\xff"[..]).await,
            Err(PreambleError::KeyTooLong(0xffff))
        ));
        assert!(matches!(
            Preamble::read(&mut &b"WWHB\x01\x07\x00\x00"[..]).await,
            Err(PreambleError::UnknownTarget(7))
        ));
        assert!(matches!(
            Preamble::read(&mut &b"WWHB\x01"[..]).await,
            Err(PreambleError::Io(_))
        ));
    }

    #[tokio::test]
    async fn answer_round_trip_and_later_status() {
        let a = Answer::new(Status::HeldElsewhere, "0.5.0");
        let bytes = a.encode();
        assert_eq!(bytes, b"WWHB\x02\x02\x050.5.0");
        assert_eq!(Answer::read(&mut &bytes[..]).await.unwrap(), a);
        let later = b"WWHB\x02\x09\x010";
        let a = Answer::read(&mut &later[..]).await.unwrap();
        assert_eq!((a.version, a.status), (2, Status::Other(9)));
    }

    /// Status numbers are frozen: an older side reads a newer one as `Other(n)`.
    #[test]
    fn status_numbers() {
        for (status, n) in [
            (Status::Ok, 0),
            (Status::UnknownDevice, 1),
            (Status::HeldElsewhere, 2),
            (Status::PreambleVersion, 3),
            (Status::Versions, 4),
            (Status::Lent, 5),
        ] {
            assert_eq!(status.to_u8(), n);
            assert_eq!(Status::from_u8(n), status);
        }
    }
}
