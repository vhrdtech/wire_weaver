//! The two ways a program asks for a hold: the requests of holds, and the calls of the trait `Arming`.

use crate::machine::{AsyncArming, AsyncMachine, BlockingArming, BlockingMachine, Machine};
use crate::requests::{Answer, at_path, indices};
use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, DeserializeShrinkWrapOwned, UNib32};
use wire_weaver::ww_version::{FullVersion, WireVersion};
use wire_weaver::{Priority, WireWeaverApiBackend, WireWeaverAsyncApiBackend};
use ww_arming::{ArmId, ArmStateOwned, End, Ended, Take};
use ww_client_server::builder::PlainKind;
use ww_client_server::hold::{
    HoldEnd, HoldEvent, HoldGranted, HoldOp, HoldProgress, HoldStateOwned, HoldToken, write_hold,
};
use ww_device::tiny_holds::{ArmCalls, Asks, HoldRequests};
use ww_si::Millis;

/// How the last hold of a level ended, as far as a program learns it.
#[derive(Debug)]
pub struct Record {
    pub event: HoldEvent,
    pub who: String,
    /// How long ago, in ms.
    pub ago: Option<u32>,
    pub done: bool,
    /// Safe values that were not written.
    pub failed: u32,
    pub step_failed: Option<bool>,
}

/// What a program learns from the answer.
#[derive(Debug)]
pub enum Outcome {
    /// With the time in force, in ms.
    Granted(u32),
    Held,
    NotHeld,
    Ended(Record),
    /// The answer says only that the program doesn't have the level; the record is that of the last holder.
    NotArmed(Option<Record>),
    Refused(String),
}

impl Outcome {
    #[track_caller]
    pub fn granted(self) -> u32 {
        match self {
            Outcome::Granted(time) => time,
            other => panic!("{other:?} instead of a hold"),
        }
    }

    #[track_caller]
    pub fn is_held(self) {
        assert!(matches!(self, Outcome::Held), "{self:?}");
    }

    #[track_caller]
    pub fn is_not_held(self) {
        let is_not = matches!(self, Outcome::NotHeld | Outcome::NotArmed(_));
        assert!(is_not, "{self:?}");
    }

    /// The end of the hold, by `event`.
    #[track_caller]
    pub fn ended_by(self, event: HoldEvent) -> Record {
        match self {
            Outcome::Ended(record) | Outcome::NotArmed(Some(record)) => {
                assert_eq!(record.event, event);
                record
            }
            other => panic!("{other:?} instead of an ended hold"),
        }
    }

    /// Refused with the common error `kind`.
    #[track_caller]
    pub fn refused(self, kind: &str) -> String {
        match self {
            Outcome::Refused(why) if why.contains(kind) => why,
            other => panic!("{other:?} instead of {kind}"),
        }
    }
}

pub trait Shape: 'static {
    type Async: Machine + WireWeaverAsyncApiBackend<Medium = ()>;
    type Blocking: Machine + WireWeaverApiBackend<Medium = ()>;
    type Asks: Asks;
    const API: FullVersion<'static>;
    const WIRE: WireVersion;
    /// Items a level has in front of its own ones.
    const OWN_ITEMS: u32;

    /// The request for `op`.
    fn hold(seq: u32, level: &[u32], op: &HoldOp<'_>) -> Vec<u8>;

    /// The request for the state of a level, where the answer to `op` doesn't have it.
    fn state(seq: u32, level: &[u32]) -> Option<Vec<u8>>;

    fn outcome(op: &HoldOp<'_>, answer: Answer, state: Option<Answer>) -> Outcome;
}

/// The requests of holds.
pub enum Holds {}

impl Shape for Holds {
    type Async = AsyncMachine;
    type Blocking = BlockingMachine;
    type Asks = HoldRequests;
    const API: FullVersion<'static> = lifecycle_api::MACHINE_FULL_GID;
    const WIRE: WireVersion = lifecycle_api::MACHINE_WIRE_VERSION;
    const OWN_ITEMS: u32 = 0;

    fn hold(seq: u32, level: &[u32], op: &HoldOp<'_>) -> Vec<u8> {
        let mut buf = [0; 256];
        let request = write_hold(&mut buf, seq, Priority::NORMAL, &indices(level), op);
        request.unwrap().to_vec()
    }

    fn state(_seq: u32, _level: &[u32]) -> Option<Vec<u8>> {
        None
    }

    fn outcome(op: &HoldOp<'_>, answer: Answer, _state: Option<Answer>) -> Outcome {
        let value = match answer {
            Answer::Ran(value) => value,
            Answer::Failed(_, why) => return Outcome::Refused(why),
        };
        if let HoldOp::Take { .. } = op {
            let granted = HoldGranted::from_ww_bytes(&value).unwrap();
            return Outcome::Granted(granted.time.get().0);
        }
        match HoldStateOwned::from_ww_bytes_owned(&value).unwrap() {
            HoldStateOwned::Held => Outcome::Held,
            HoldStateOwned::Ended { record } => Outcome::Ended(Record {
                event: record.event,
                who: record.who,
                ago: Some(record.ago.get().0),
                done: record.progress != HoldProgress::Acting,
                failed: record.more.get().0,
                step_failed: Some(record.progress == HoldProgress::StepFailed),
            }),
            _ => Outcome::NotHeld,
        }
    }
}

/// The calls of the trait.
pub enum Arms {}

/// `Arming` is the first item of each level.
const ARMING: u32 = 0;

impl Arms {
    fn call(seq: u32, level: &[u32], method: u32, args: &[u8]) -> Vec<u8> {
        let path = [level, &[ARMING, method]].concat();
        at_path(seq, &path, PlainKind::Call(args), Priority::NORMAL)
    }
}

/// The bits of a token, which a program knows.
fn id_of(token: &HoldToken) -> ArmId {
    use wire_weaver::shrink_wrap::SerializeShrinkWrap;
    let mut buf = [0; 16];
    let bytes = token.to_ww_bytes(&mut buf).unwrap();
    ArmId(u64::from_ww_bytes(bytes).unwrap())
}

impl Shape for Arms {
    type Async = AsyncArming;
    type Blocking = BlockingArming;
    type Asks = ArmCalls<ARMING>;
    const API: FullVersion<'static> = tiny_arming_api::MACHINE_FULL_GID;
    const WIRE: WireVersion = tiny_arming_api::MACHINE_WIRE_VERSION;
    const OWN_ITEMS: u32 = 1;

    fn hold(seq: u32, level: &[u32], op: &HoldOp<'_>) -> Vec<u8> {
        use wire_weaver::shrink_wrap::BufWriter;
        let mut buf = [0; 64];
        let mut wr = BufWriter::new(&mut buf);
        let method = match op {
            HoldOp::Take { token, time, who } => {
                wr.write(&id_of(token)).unwrap();
                wr.write(&Some(Take { time: *time, who })).unwrap();
                0
            }
            HoldOp::Feed { token } => {
                wr.write(&id_of(token)).unwrap();
                wr.write(&None::<Take<'_>>).unwrap();
                0
            }
            HoldOp::End { token, how } => {
                wr.write(&id_of(token)).unwrap();
                wr.write(&match how {
                    HoldEnd::Closed => End::Closed,
                    HoldEnd::Leave => End::Leave,
                    _ => End::Lost,
                })
                .unwrap();
                1
            }
            other => panic!("the trait has no {other:?}"),
        };
        let args = wr.finish_and_take().unwrap().to_vec();
        Self::call(seq, level, method, &args)
    }

    fn state(seq: u32, level: &[u32]) -> Option<Vec<u8>> {
        let path = [level, &[ARMING, 2]].concat();
        Some(at_path(seq, &path, PlainKind::Read, Priority::NORMAL))
    }

    fn outcome(op: &HoldOp<'_>, answer: Answer, state: Option<Answer>) -> Outcome {
        let state = state.map(|state| ArmStateOwned::from_ww_bytes_owned(&state.ran()).unwrap());
        let record = match state {
            Some(ArmStateOwned::Ended {
                by,
                why,
                done,
                failed,
            }) => Some(Record {
                event: match why {
                    Ended::Closed => HoldEvent::Closed,
                    Ended::Left => HoldEvent::Left,
                    Ended::GoingDown => HoldEvent::GoingDown,
                    Ended::Start => HoldEvent::Start,
                    _ => HoldEvent::Lost,
                },
                who: by,
                ago: None,
                done,
                failed: failed.get().0,
                step_failed: None,
            }),
            _ => None,
        };
        match (answer, op, record) {
            (Answer::Failed(_, why), _, record) if why.contains("WrongState") => {
                Outcome::NotArmed(record)
            }
            (Answer::Failed(_, why), ..) => Outcome::Refused(why),
            (Answer::Ran(time), HoldOp::Take { .. }, _) => {
                let time = Millis::<UNib32>::from_ww_bytes(&time).unwrap();
                Outcome::Granted(time.get().0)
            }
            (Answer::Ran(_), HoldOp::End { .. }, Some(record)) => Outcome::Ended(record),
            (Answer::Ran(_), ..) => Outcome::Held,
        }
    }
}
