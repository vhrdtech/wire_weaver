//! Requests as a host writes them, and what it reads out of an answer.

use wire_weaver::Priority;
use wire_weaver::shrink_wrap::either_any_vec::EitherAnyVec;
use wire_weaver::shrink_wrap::{
    BufReader, BufWriter, DeserializeShrinkWrap, RefBox, RefVec, SerializeShrinkWrap, UNib32,
    UVlq32Backfill,
};
use wire_weaver::ww_version::{ApiHash, ApiHashPair};
use ww_arming::{ArmId, ArmState, End, EndRecord, Ended, Granted, NotArmed, Take};
use ww_client_server::builder::{PlainKind, RequestWriter, StreamKind, write_request};
use ww_client_server::extended::ExtendedKind;
use ww_client_server::mount::ApiTag;
use ww_client_server::observe::{ObserveEntry, ObserveMode, ObserveRequest};
use ww_client_server::util::{Reply, read_reply};
use ww_client_server::{
    ErrorOwned, MultiArgs, MultiIndex, PathKind, Request, RequestKind, ResourceIndex,
};
use ww_device::ww_link::{Hello, LinkSetup, Message, Role};
use ww_si::origins::UnixMicros;
use ww_si::{Micros, Millis};

/// The path of the trait in each level.
pub const MOTOR: &[u32] = &[0, 0];
pub const AXIS_0: &[u32] = &[1, 0, 0];
pub const AXIS_1: &[u32] = &[1, 1, 0];
/// An axis without a place
pub const AXIS_2: &[u32] = &[1, 2, 0];
pub const LASER: &[u32] = &[2, 1];

/// Items of the levels.
pub const MOTOR_ON: &[u32] = &[0, 1];
pub const AXIS_0_COMMIT: &[u32] = &[1, 0];
pub const AXIS_0_SPEED: &[u32] = &[1, 0, 1];
pub const AXIS_0_PLAN: &[u32] = &[1, 0, 5];
pub const AXIS_0_LAMP: &[u32] = &[1, 0, 7, 0];
pub const AXIS_0_JOG: &[u32] = &[1, 0, 3];
pub const AXIS_1_JOG: &[u32] = &[1, 1, 3];
pub const LASER_POWER: &[u32] = &[2, 0];
/// An item of the API in the head's slot.
pub const LASER_HEAD: &[u32] = &[2, 2, 1, 0];
pub const RESTART: &[u32] = &[3];
pub const FAN: &[u32] = &[4, 0];
pub const FAN_ON: &[u32] = &[4, 1];
/// `true` as a value.
pub const ON: u8 = 0x80;

/// The programs of these tests, each with one id for all its levels.
pub const A: u64 = 0xA11C_E000_1111_2222;
pub const B: u64 = 0xB0B0_0000_3333_4444;

/// The shared time when the device's clock is at 0.
pub const EPOCH_MS: u64 = 1_700_000_000_000;

pub fn indices(path: &[u32]) -> Vec<ResourceIndex> {
    let ids = path.iter().map(|id| ResourceIndex::new(UNib32(*id)));
    ids.collect()
}

pub fn plain(seq: u32, path: &[u32], kind: PlainKind<'_>, priority: Priority) -> Vec<u8> {
    let mut buf = [0; 128];
    let request = write_request(&mut buf, seq, priority, &indices(path), kind);
    request.unwrap().to_vec()
}

pub fn read(seq: u32, path: &[u32]) -> Vec<u8> {
    plain(seq, path, PlainKind::Read, Priority::NORMAL)
}

pub fn write(seq: u32, path: &[u32], value: u8) -> Vec<u8> {
    plain(seq, path, PlainKind::Write(&[value]), Priority::NORMAL)
}

pub fn call(seq: u32, path: &[u32]) -> Vec<u8> {
    plain(seq, path, PlainKind::Call(&[]), Priority::NORMAL)
}

fn call_arming(
    seq: u32,
    level: &[u32],
    method: u32,
    args: impl FnOnce(&mut BufWriter<'_>),
) -> Vec<u8> {
    let mut buf = [0; 64];
    let mut wr = BufWriter::new(&mut buf);
    args(&mut wr);
    let args = wr.finish_and_take().unwrap();
    let path = [level, &[method]].concat();
    plain(seq, &path, PlainKind::Call(args), Priority::NORMAL)
}

/// `arm` for `time` ms, `None` for the author's time.
pub fn arm_for(seq: u32, level: &[u32], id: u64, who: &str, time: Option<u32>) -> Vec<u8> {
    call_arming(seq, level, 0, |wr| {
        wr.write(&ArmId::from_random(id)).unwrap();
        let time = time.map(|time| Millis::new(UNib32(time)));
        wr.write(&Take { time, who }).unwrap();
    })
}

pub fn ping(seq: u32, level: &[u32], id: u64) -> Vec<u8> {
    call_arming(seq, level, 1, |wr| {
        wr.write(&ArmId::from_random(id)).unwrap()
    })
}

pub fn disarm(seq: u32, level: &[u32], id: u64, how: End) -> Vec<u8> {
    call_arming(seq, level, 2, |wr| {
        wr.write(&ArmId::from_random(id)).unwrap();
        wr.write(&how).unwrap();
    })
}

/// The call of an item at the time `ms` of the device's clock.
pub fn call_at(seq: u32, ms: u64, path: &[u32]) -> Vec<u8> {
    at_time(ms, &call(seq, path))
}

/// `request`, to run at the time `ms` of the device's clock.
pub fn at_time(ms: u64, request: &[u8]) -> Vec<u8> {
    let plain = Request::from_ww_bytes(request).unwrap();
    let request = Request {
        seq: UVlq32Backfill(0),
        priority: plain.priority,
        context: Default::default(),
        path_kind: plain.path_kind,
        kind: RequestKind::At {
            t: UnixMicros::from_raw((EPOCH_MS + ms) * 1000),
            kind: RefBox::new(&plain.kind),
        },
    };
    let mut buf = [0; 128];
    let len = request.to_ww_bytes(&mut buf).unwrap().len();
    Request::set_seq(&mut buf[..len], plain.seq.0)
        .unwrap()
        .to_vec()
}

/// `request`, built for some API in a mount slot.
pub fn in_slot(request: &[u8]) -> Vec<u8> {
    let plain = Request::from_ww_bytes(request).unwrap();
    let hash = ApiHashPair {
        no_docs: ApiHash::new(&[1, 2, 3, 4]),
        with_docs: ApiHash::new(&[]),
    };
    let op = ExtendedKind::InMount {
        api: ApiTag::of(&hash).unwrap(),
        kind: RefBox::new(&plain.kind),
    };
    let mut tagged = plain.clone();
    tagged.kind = RequestKind::Extended {
        op: RefBox::new(&op),
    };
    let mut buf = [0; 128];
    let len = tagged.to_ww_bytes(&mut buf).unwrap().len();
    let request = Request::set_seq(&mut buf[..len], plain.seq.0);
    request.unwrap().to_vec()
}

/// Observes the property `state` of a level: every change of it.
pub fn observe_state(seq: u32, level: &[u32]) -> Vec<u8> {
    let entries = [ObserveEntry {
        index: ResourceIndex::new(UNib32(3)),
        mode: ObserveMode::OnChange {
            min: Micros::new(UNib32(0)),
        },
    }];
    let what = ObserveRequest {
        entries: RefVec::Slice { slice: &entries },
        patch: true,
        budget: None,
    };
    let mut buf = [0; 128];
    let path = indices(level);
    let kind = StreamKind::Observe;
    let mut request =
        RequestWriter::to_stream(&mut buf, seq, Priority::NORMAL, &path, &kind).unwrap();
    request.data().write(&what).unwrap();
    request.finish().unwrap().to_vec()
}

/// The requests `take`, `take` without a time, `feed`, `values`, `end` and `describe` of a hold on the first level, as
/// wire_weaver 0.30 wrote them. `ExtendedKind` had them under the number 0, which stays reserved.
pub fn old_hold_requests() -> Vec<Vec<u8>> {
    let requests = [
        "8080808000400f0088776655443322118ce762656e63680501a1",
        "8080808000400f00887766554433221100000391",
        "8080808000400f0188776655443322110191",
        "8080808000400f0288776655443322110001111cd4881322053203a1",
        "8080808000400f03887766554433221110010391",
        "8080808000400f0411",
    ];
    let byte = |hex: &[u8]| {
        let hex = str::from_utf8(hex).expect("hex digits");
        u8::from_str_radix(hex, 16).expect("hex digits")
    };
    let requests = requests.into_iter();
    requests
        .map(|hex| hex.as_bytes().chunks(2).map(byte).collect())
        .collect()
}

/// Any request to an item.
pub fn of_kind(seq: u32, path: &[u32], kind: RequestKind<'_>) -> Vec<u8> {
    let path = indices(path);
    let request = Request {
        seq: UVlq32Backfill(0),
        priority: Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: PathKind::Absolute {
            path: RefVec::Slice { slice: &path },
        },
        kind,
    };
    let mut buf = [0; 128];
    let len = request.to_ww_bytes(&mut buf).unwrap().len();
    if seq == 0 {
        return buf[..len].to_vec();
    }
    Request::set_seq(&mut buf[..len], seq).unwrap().to_vec()
}

/// Calls all three methods of a level's arming in one request.
pub fn call_all(seq: u32, level: &[u32]) -> Vec<u8> {
    let methods = indices(&[0, 1, 2]);
    let kind = RequestKind::MultiCall {
        multi_idx: MultiIndex::List(RefVec::Slice { slice: &methods }),
        in_each_array_id: None,
        multi_args: MultiArgs::Same(RefVec::Slice { slice: &[] }),
    };
    of_kind(seq, level, kind)
}

/// What a host sends to set up its link.
pub fn setup(host: u8) -> [Message<'static>; 2] {
    let token = 0x5EED_0000 + u64::from(host);
    [
        Message::Hello(Hello::new(Role::Host, ww_client_server::GENERATION, token)),
        Message::LinkSetup(LinkSetup {
            host_user_version: arming_api::MACHINE_FULL_GID,
            host_max_message_len: 512,
            token,
            client_meta: None,
            host_user_wire: Some(arming_api::MACHINE_WIRE_VERSION),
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

    /// Why the device refused it, at the site `site`.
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

    /// The time in force of an `arm`, in ms.
    #[track_caller]
    pub fn granted(self) -> u32 {
        self.terms().time.get().0
    }

    /// What an `arm` returned.
    #[track_caller]
    pub fn terms(self) -> Granted {
        Granted::from_ww_bytes(&self.ran()).unwrap()
    }

    /// What a `ping` or `disarm` returned.
    #[track_caller]
    pub fn done(self) -> Result<(), NotArmed> {
        Result::from_ww_bytes(&self.ran()).unwrap()
    }

    #[track_caller]
    pub fn not_known(self) {
        assert_eq!(self.done(), Err(NotArmed::UnknownId));
    }

    /// The end of the program's arming, for the reason `why`.
    #[track_caller]
    pub fn ended(self, why: Ended) -> EndRecord {
        match self.done() {
            Err(NotArmed::Ended(end)) => {
                assert_eq!(end.why, why);
                end
            }
            other => panic!("{other:?} instead of an ended arming"),
        }
    }

    /// The sites that refused each call of [call_all].
    #[track_caller]
    pub fn all_refused_at(self) -> Vec<u32> {
        let answer = self.ran();
        let items = EitherAnyVec::des_shrink_wrap(&mut BufReader::new(&answer)).unwrap();
        let mut items = items.iter();
        let mut site = || {
            let item: Result<(), ErrorOwned> = items.next_owned::<ErrorOwned, ()>().unwrap().into();
            item.unwrap_err().err_seq.0
        };
        vec![site(), site(), site()]
    }

    /// The value of the property `state`.
    #[track_caller]
    pub fn state(self) -> ArmState {
        ArmState::from_ww_bytes(&self.ran()).unwrap()
    }
}
