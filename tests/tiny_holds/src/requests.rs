//! Requests as a host writes them, and what it reads out of an answer.

use crate::shape::Shape;
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::{RefBox, RefVec, SerializeShrinkWrap, UNib32, UVlq32Backfill};
use ww_client_server::builder::{PlainKind, write_request};
use ww_client_server::hold::{HoldEnd, HoldOp, HoldToken};
use ww_client_server::util::{Reply, read_reply};
use ww_client_server::{PathKind, Request, RequestKind, ResourceIndex};
use ww_device::ww_link::{Hello, LinkSetup, Message, Role};
use ww_si::origins::UnixMicros;

/// The levels of the machines.
pub const MOTOR: &[u32] = &[0];
pub const AXIS_0: &[u32] = &[1, 0];
pub const AXIS_1: &[u32] = &[1, 1];
pub const LASER: &[u32] = &[2];

/// An item of a level, numbered without its `Arming`; `None` is the level itself.
#[derive(Clone, Copy)]
pub struct Of(pub &'static [u32], pub Option<u32>);

pub const MOTOR_ON: Of = Of(MOTOR, Some(0));
pub const AXIS_0_SPEED: Of = Of(AXIS_0, Some(0));
pub const AXIS_0_JOG: Of = Of(AXIS_0, Some(2));
pub const AXIS_0_COMMIT: Of = Of(AXIS_0, None);
pub const AXIS_1_JOG: Of = Of(AXIS_1, Some(2));
pub const LASER_POWER: Of = Of(LASER, Some(0));
pub const RESTART: Of = Of(&[3], None);

/// The programs of these tests, each with one token for all its holds.
pub const A: u64 = 0xA11C_E000_1111_2222;
pub const B: u64 = 0xB0B0_0000_3333_4444;

/// The shared time when the device's clock is at 0.
pub const EPOCH_MS: u64 = 1_700_000_000_000;

fn path<S: Shape>(of: Of) -> Vec<u32> {
    let item = of.1.map(|item| item + S::OWN_ITEMS);
    of.0.iter().copied().chain(item).collect()
}

pub fn indices(path: &[u32]) -> Vec<ResourceIndex> {
    let ids = path.iter().map(|id| ResourceIndex::new(UNib32(*id)));
    ids.collect()
}

pub fn plain<S: Shape>(seq: u32, of: Of, kind: PlainKind<'_>, priority: Priority) -> Vec<u8> {
    at_path(seq, &path::<S>(of), kind, priority)
}

pub fn at_path(seq: u32, path: &[u32], kind: PlainKind<'_>, priority: Priority) -> Vec<u8> {
    let mut buf = [0; 128];
    let request = write_request(&mut buf, seq, priority, &indices(path), kind);
    request.unwrap().to_vec()
}

pub fn write<S: Shape>(seq: u32, of: Of, value: u8) -> Vec<u8> {
    plain::<S>(seq, of, PlainKind::Write(&[value]), Priority::NORMAL)
}

pub fn call<S: Shape>(seq: u32, of: Of) -> Vec<u8> {
    plain::<S>(seq, of, PlainKind::Call(&[]), Priority::NORMAL)
}

pub fn take(token: u64, who: &str) -> HoldOp<'_> {
    let token = HoldToken::from_random(token);
    HoldOp::Take {
        token,
        time: None,
        who,
    }
}

pub fn feed(token: u64) -> HoldOp<'static> {
    let token = HoldToken::from_random(token);
    HoldOp::Feed { token }
}

pub fn end(token: u64, how: HoldEnd) -> HoldOp<'static> {
    let token = HoldToken::from_random(token);
    HoldOp::End { token, how }
}

/// The call of `path` at the time `ms` of the device's clock.
pub fn call_at<S: Shape>(seq: u32, ms: u64, of: Of) -> Vec<u8> {
    let path = indices(&path::<S>(of));
    let call = RequestKind::Call {
        args: wire_weaver::shrink_wrap::tail_bytes::TailBytes(&[]),
    };
    let request = Request {
        seq: UVlq32Backfill(0),
        priority: Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: PathKind::Absolute {
            path: RefVec::Slice { slice: &path },
        },
        kind: RequestKind::At {
            t: UnixMicros::from_raw((EPOCH_MS + ms) * 1000),
            kind: RefBox::new(&call),
        },
    };
    let mut buf = [0; 128];
    let len = request.to_ww_bytes(&mut buf).unwrap().len();
    Request::set_seq(&mut buf[..len], seq).unwrap().to_vec()
}

/// What a host sends to set up its link.
pub fn setup<S: Shape>(host: u8) -> [Message<'static>; 2] {
    let token = 0x5EED_0000 + u64::from(host);
    [
        Message::Hello(Hello::new(Role::Host, ww_client_server::GENERATION, token)),
        Message::LinkSetup(LinkSetup {
            host_user_version: S::API,
            host_max_message_len: 512,
            token,
            client_meta: None,
            host_user_wire: Some(S::WIRE),
            host_model_wire: None,
        }),
    ]
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    Ran(Vec<u8>),
    Failed(u32, String),
}

impl Answer {
    /// The answer in `event`, when it is one to the request `seq`.
    pub fn read(event: &[u8], seq: u32) -> Option<Self> {
        match read_reply(event).unwrap() {
            (at, Reply::Ran(value)) if at == seq => Some(Answer::Ran(value.to_vec())),
            (at, Reply::Failed(e)) if at == seq => {
                use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
                let kind = ww_client_server::ErrorKind::from_ww_bytes(e.kind);
                Some(Answer::Failed(e.err_seq, format!("{kind:?}")))
            }
            _ => None,
        }
    }

    #[track_caller]
    pub fn ran(self) -> Vec<u8> {
        match self {
            Answer::Ran(value) => value,
            Answer::Failed(at, kind) => panic!("refused at {at}: {kind}"),
        }
    }

    /// Why the device refused it.
    #[track_caller]
    pub fn refused(self, site: u32) -> String {
        match self {
            Answer::Ran(_) => panic!("not refused"),
            Answer::Failed(at, kind) => {
                assert_eq!(at, site, "{kind}");
                kind
            }
        }
    }
}
