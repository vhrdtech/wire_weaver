//! A module with a level that programs arm (SRV-122): the bench of `python_arming_api`. `ww_device`'s table of armings
//! runs in a device's link, not in a module, so this one answers `arm`, `ping`, `disarm` and `state` of its motor itself.
//! It ends no arming by a clock: an hour is longer than any test, and one that is to run out of time does at a ping.

use wire_weaver::shrink_wrap::{
    ArrayString, DeserializeShrinkWrap, Error as ShrinkWrapError, SerializeShrinkWrap, UNib32,
};
use ww_arming::calls::{ARM, ArmArgs, DISARM, DisarmArgs, PING, PingArgs};
use ww_arming::{ArmId, ArmState, End, EndRecord, Ended, Granted, NAME_LEN_MAX, NotArmed, Steps};
use ww_client_server::{EventKind, PathKind, Request, RequestKind};
use ww_device::mount::flat::Introspections;
use ww_device::mount::{Module, ModuleError, Outbox};
use ww_si::{Fixed, Millis};

mod model {
    wire_weaver::ww_codegen!(python_arming_api::Bench, bundle = "no_docs");
}

/// `motor` in the bench, `arming` and `enabled` in the motor.
const MOTOR: u32 = 0;
const ARMING: u32 = 0;
const ENABLED: u32 = 1;
/// The property `state` of the trait `Arming`.
const STATE: u32 = 3;
/// The time of the motor's author.
const TIME: Millis<UNib32> = Millis::new(UNib32(3_600_000));
/// The time of a motor whose arming runs out, see [RigModule::time_over_at_ping].
const SHORT_TIME: Millis<UNib32> = Millis::new(UNib32(200));

type Name = ArrayString<NAME_LEN_MAX>;

/// Who has the motor, and how the last arming ended.
#[derive(Default)]
pub struct RigModule {
    armed: Option<(ArmId, Name)>,
    ended: Option<(ArmId, Name, EndRecord)>,
    /// The motor's output.
    enabled: bool,
    /// Pings left until one comes too late, `None` when none does.
    pings_left: Option<u32>,
    /// Clients that still get the model.
    introspections: Introspections,
}

impl RigModule {
    /// A motor that takes the `nth` ping of an arming as one that came too late, so no clock decides.
    pub fn time_over_at_ping(nth: u32) -> Self {
        RigModule {
            pings_left: Some(nth),
            ..RigModule::default()
        }
    }

    fn time(&self) -> Millis<UNib32> {
        self.pings_left.map_or(TIME, |_| SHORT_TIME)
    }

    fn arm(&mut self, args: &[u8]) -> Result<Granted, ShrinkWrapError> {
        let ArmArgs { id, take } = ArmArgs::from_ww_bytes(args)?;
        self.armed = Some((id, Name::try_from(take.who).unwrap_or_default()));
        Ok(Granted {
            time: take.time.unwrap_or(self.time()),
            keeps_going: false,
        })
    }

    /// Why the program `id` doesn't have the motor.
    fn refusal(&self, id: ArmId) -> NotArmed {
        match &self.ended {
            Some((of, _, end)) if *of == id => NotArmed::Ended(*end),
            _ => NotArmed::UnknownId,
        }
    }

    fn has(&self, id: ArmId) -> bool {
        self.armed.as_ref().is_some_and(|(of, _)| *of == id)
    }

    fn ping(&mut self, id: ArmId) -> Result<(), NotArmed> {
        if let Some(left) = &mut self.pings_left {
            *left = left.saturating_sub(1);
            if *left == 0 {
                self.end(Ended::TimeOver, false);
            }
        }
        if self.has(id) {
            Ok(())
        } else {
            Err(self.refusal(id))
        }
    }

    fn disarm(&mut self, id: ArmId, how: End) -> Result<(), NotArmed> {
        if !self.has(id) {
            return Err(self.refusal(id));
        }
        let why = match how {
            End::Closed => Ended::Closed,
            End::Leave => Ended::Left,
            End::Stopped => Ended::Stopped,
            _ => Ended::Lost,
        };
        self.end(why, how == End::Leave);
        Ok(())
    }

    /// Ends the arming there is, the output safe unless it is `kept`.
    fn end(&mut self, why: Ended, kept: bool) {
        let end = EndRecord {
            why,
            done: true,
            kept,
            steps: Steps::Fine,
            failed: Fixed::new(UNib32(0)),
        };
        if let Some((id, by)) = self.armed.take() {
            self.ended = Some((id, by, end));
            self.enabled &= kept;
        }
    }

    fn state(&self) -> ArmState {
        let ago = Millis::new(UNib32(0));
        match (&self.armed, &self.ended) {
            (Some((_, by)), _) => ArmState::Armed {
                by: *by,
                time: self.time(),
                ago,
            },
            (None, Some((_, by, end))) => ArmState::Ended {
                by: *by,
                ago,
                end: *end,
            },
            (None, None) => ArmState::Free,
        }
    }

    /// The value that answers a call of `method` of the trait `Arming`, in `out`.
    fn call<'o>(
        &mut self,
        method: u32,
        args: &[u8],
        out: &'o mut [u8],
    ) -> Result<&'o [u8], ModuleError> {
        let fault = |_: ShrinkWrapError| ModuleError::Fault;
        match method {
            ARM => self.arm(args).map_err(fault)?.to_ww_bytes(out),
            PING => {
                let PingArgs { id } = PingArgs::from_ww_bytes(args).map_err(fault)?;
                self.ping(id).to_ww_bytes(out)
            }
            DISARM => {
                let DisarmArgs { id, how } = DisarmArgs::from_ww_bytes(args).map_err(fault)?;
                self.disarm(id, how).to_ww_bytes(out)
            }
            _ => return Err(ModuleError::Fault),
        }
        .map_err(fault)
    }
}

impl Module for RigModule {
    fn model(&self) -> &[u8] {
        &model::BENCH_BUNDLE
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        let request = Request::from_ww_bytes(request).map_err(|_| ModuleError::Fault)?;
        let PathKind::Absolute { path } = &request.path_kind else {
            return Err(ModuleError::Fault);
        };
        let path: Result<Vec<u32>, _> = path.iter().map(|id| id.map(|id| id.get().0)).collect();
        let path = path.map_err(|_| ModuleError::Fault)?;
        if matches!(request.kind, RequestKind::Introspect) {
            self.introspections.add(request.seq.0);
            self.introspections.send(&model::BENCH_BUNDLE, events);
            return Ok(&[]);
        }
        let mut value = [0; 64];
        let answer = match (&request.kind, path.as_slice()) {
            (RequestKind::Call { args }, &[MOTOR, ARMING, method]) => {
                Some(self.call(method, args.as_slice(), &mut value)?)
            }
            (RequestKind::Read, &[MOTOR, ARMING, STATE]) => Some(
                self.state()
                    .to_ww_bytes(&mut value)
                    .map_err(|_| ModuleError::Fault)?,
            ),
            (RequestKind::Read, &[MOTOR, ENABLED]) => Some(
                self.enabled
                    .to_ww_bytes(&mut value)
                    .map_err(|_| ModuleError::Fault)?,
            ),
            (RequestKind::Write { data }, &[MOTOR, ENABLED]) => {
                self.enabled =
                    bool::from_ww_bytes(data.as_slice()).map_err(|_| ModuleError::Fault)?;
                None
            }
            _ => return Err(ModuleError::Fault),
        };
        // a dropped arming says its end without asking for an answer
        if request.seq.0 == 0 {
            return Ok(&[]);
        }
        match answer {
            Some(data) => ww_client_server::util::ser_value_event(reply, request.seq.0, data),
            None => ww_client_server::util::ser_ok_event(reply, request.seq.0, EventKind::Written),
        }
        .map_err(|_| ModuleError::ReplyTooLong)
    }

    fn poll(&mut self, events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        self.introspections.send(&model::BENCH_BUNDLE, events);
        Ok(())
    }
}
