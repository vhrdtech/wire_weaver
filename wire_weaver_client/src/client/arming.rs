//! Levels a program arms through the trait `ww_arming::Arming` (SRV-122): it takes a level, pings, and the device writes
//! the level's safe values when the pings stop. See [Commander::prepare_arm](crate::Commander::prepare_arm).

use crate::client::hold::clock;
use crate::client::hold::kept::{Ask, Asking, Ending, KeptLevel, Terms};
use crate::client::hold::state::{HoldRegistry, Sign};
use crate::rt::StdInstant;
use crate::{CallError, DecodeReply, Error, Promise};
use std::fmt::{Debug, Display, Formatter};
use std::time::Duration;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned, UNib32};
use ww_arming::calls::{self, ArmArgsOwned, DisarmArgs, PingArgs};
use ww_arming::{ArmId, End, EndRecord, Ended, Granted, NotArmed, TakeOwned};
use ww_client_server::{PathKindOwned, RequestKindOwned, ResourceIndex};
use ww_error::RawCommonErrorOwned;
use ww_self::{ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ApiLevelLocationOwned};
use ww_si::Millis;

pub(crate) mod paths;
#[cfg(feature = "hub")]
pub(crate) mod tell;

/// A level this program had armed and has no more: which one, since when and why. See [Error::ArmingLost].
#[derive(Clone, Debug)]
pub struct ArmingLost {
    level: String,
    pub(crate) since: StdInstant,
    why: ArmingLoss,
}

/// Why a level is no longer armed.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum ArmingLoss {
    /// The device ended it, and says why, and whether its safe values are written.
    Ended(EndRecord),
    /// The device knows no such program: it restarted since, or another one armed the level.
    Unknown,
    /// No ping was answered within the time, so the device took the program for lost. Its record comes with the next
    /// answer.
    Silent {
        /// The time that passed.
        time: Millis<u32>,
    },
}

impl ArmingLost {
    pub(crate) fn new(level: String, since: StdInstant, why: ArmingLoss) -> Self {
        ArmingLost { level, since, why }
    }

    /// The level, by its name in the API: `supply[1]`.
    pub fn level(&self) -> &str {
        &self.level
    }

    /// Why.
    pub fn why(&self) -> &ArmingLoss {
        &self.why
    }

    /// The time since it ended, or since this program learned of it where nobody knows more.
    pub fn ago(&self) -> Duration {
        clock::now().saturating_duration_since(self.since)
    }
}

impl Display for ArmingLost {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let ago = Duration::from_millis(self.ago().as_millis().try_into().unwrap_or(u64::MAX));
        write!(f, "the arming of {} was lost {ago:?} ago: ", self.level)?;
        let end = match &self.why {
            ArmingLoss::Ended(end) => end,
            ArmingLoss::Unknown => {
                return f.write_str(
                    "the device knows no such program, it restarted or another program armed the level",
                );
            }
            ArmingLoss::Silent { time } => {
                return write!(f, "no ping was answered within {} ms", time.get());
            }
        };
        f.write_str(match end.why {
            Ended::Closed => "it was ended",
            Ended::TimeOver => "the device got no ping in time",
            Ended::Lost => "the ww hub or the link took this program for gone",
            Ended::Stopped => "a person stopped it",
            Ended::Left => "it was ended, the outputs were left as they are",
            Ended::GoingDown => "the device was about to restart or to lose its power",
            Ended::Start => "the device started again",
            Ended::Unknown(_) => "the device ended it for a reason this client doesn't know",
        })?;
        match end.failed.get().0 {
            0 => Ok(()),
            failed => write!(f, ", {failed} safe values failed"),
        }
    }
}

impl std::error::Error for ArmingLost {}

impl From<ArmingLost> for Error {
    fn from(lost: ArmingLost) -> Self {
        Error::ArmingLost(Box::new(lost))
    }
}

/// Whether `item` of an API is the trait `Arming`, also where `bundle` only names it. The trait arms one level, so an array
/// of it is none.
pub(crate) fn is_arming(bundle: &ApiBundleOwned, item: &ApiItemOwned) -> bool {
    let ApiItemKindOwned::Trait { trait_idx, .. } = &item.kind else {
        return false;
    };
    let (crate_idx, name) = match bundle.traits.get(trait_idx.0 as usize) {
        Some(ApiLevelLocationOwned::InLine { level, .. }) => (level.crate_idx, &level.trait_name),
        Some(ApiLevelLocationOwned::SkippedFullVersion {
            crate_idx,
            trait_name,
            ..
        }) => (*crate_idx, trait_name),
        _ => return false,
    };
    let its_crate = bundle.crate_name(crate_idx.0);
    name == "Arming" && !item.is_array() && its_crate.is_ok_and(|name| name == "ww_arming")
}

/// Where the trait is mounted in the level at `level`: the place of [Commander::prepare_arm].
///
/// [Commander::prepare_arm]: crate::Commander::prepare_arm
#[derive(Clone)]
pub(crate) struct ArmingCalls {
    id: ArmId,
    /// The trait's item id in the level
    mount: UNib32,
}

impl ArmingCalls {
    /// The calls of the trait mounted at item `mount` of `level`, for the program whose levels `registry` has.
    pub(crate) fn mounted_at(
        mount: UNib32,
        registry: &HoldRegistry,
        level: &PathKindOwned,
    ) -> Result<Self, Error> {
        let PathKindOwned::Absolute { path } = level else {
            return Err(Error::User(
                "a level is armed by its path: the API of this device isn't known".into(),
            ));
        };
        let mut arming = path.clone();
        arming.push(ResourceIndex::new(mount));
        registry.note_arming(arming);
        let id = registry.arm_id();
        Ok(ArmingCalls { id, mount })
    }

    fn call(&self, level: &PathKindOwned, method: u32, args: Vec<u8>) -> Ask {
        let mut level = level.clone();
        // `mounted_at` took no other kind
        if let PathKindOwned::Absolute { path } = &mut level {
            path.extend([
                ResourceIndex::new(self.mount),
                ResourceIndex::new(UNib32(method)),
            ]);
        }
        let args = TailBytesOwned(args);
        (level, RequestKindOwned::Call { args })
    }

    fn disarm(&self, level: &PathKindOwned, how: End) -> Result<Ask, Error> {
        let args = DisarmArgs { id: self.id, how }.to_ww_bytes_owned()?;
        Ok(self.call(level, calls::DISARM, args))
    }

    /// Takes `level` for the program named `who`.
    pub(crate) fn take(
        &self,
        level: &PathKindOwned,
        time: Option<Millis<u32>>,
        who: String,
    ) -> Result<Ask, Error> {
        let args = ArmArgsOwned {
            id: self.id,
            take: TakeOwned {
                time: time.map(|time| Millis::new(UNib32(time.get()))),
                who,
            },
        };
        Ok(self.call(level, calls::ARM, args.to_ww_bytes_owned()?))
    }

    /// The device's answer to it.
    pub(crate) fn taken(answer: &[u8]) -> Result<Terms, Error> {
        let granted = Granted::from_ww_bytes_owned(answer)?;
        Ok(Terms {
            time: Millis::new(granted.time.get().0),
            keeps_going: granted.keeps_going,
        })
    }

    /// A sign of life for `level`.
    pub(crate) fn sign(&self, level: &PathKindOwned) -> Result<Ask, Error> {
        let args = PingArgs { id: self.id }.to_ww_bytes_owned()?;
        Ok(self.call(level, calls::PING, args))
    }

    /// What the device's answer to it says.
    pub(crate) fn signed(answer: &[u8]) -> Result<Sign, Error> {
        let answer: Result<(), CallError<NotArmed>> = DecodeReply::decode_reply(answer);
        let why = match answer {
            Ok(()) => return Ok(Sign::Kept),
            Err(CallError::Device(NotArmed::Ended(end))) => ArmingLoss::Ended(end),
            Err(CallError::Device(NotArmed::UnknownId)) => ArmingLoss::Unknown,
            Err(CallError::Device(_)) => return Ok(Sign::Unclear),
            Err(e) => return Err(Error::Other(e.to_string())),
        };
        Ok(Sign::Over(why))
    }

    /// Whether a sign that failed with this error never reached the device, so that it says nothing about the level.
    ///
    /// A device never answers a ping with `InUse`. The ww hub does, for another program's claim, until it was told of the
    /// level: right after a handover, or always where it is older than `Hub::armed`.
    pub(crate) fn is_kept_out(e: &Error) -> bool {
        matches!(e.common(), Some(RawCommonErrorOwned::InUse { .. }))
    }

    /// The program is gone.
    pub(crate) fn lost(&self, level: &PathKindOwned) -> Result<Ask, Error> {
        self.disarm(level, End::Lost)
    }
}

/// A level to arm, see [Commander::prepare_arm](crate::Commander::prepare_arm).
#[must_use = "PreparedArm does nothing, unless send(), blocking_send() or promise() is used"]
pub struct PreparedArm {
    pub(crate) asking: Asking,
    /// The item id of the trait's mount in the level
    pub(crate) mount: UNib32,
}

impl PreparedArm {
    /// Ask for this time instead of the author's. The device cuts a longer one to what the level allows,
    /// [Armed::time] is the one in force.
    pub fn time(mut self, time: Millis<u32>) -> Self {
        self.asking.time = Some(time);
        self
    }

    /// Let the client ping, from its event loop, for as long as the [Armed] lives. That says that the process runs and
    /// the link works, not that the program still does its work: a program whose loop may hang pings itself, with
    /// [Armed::alive].
    pub fn auto_ping(mut self) -> Self {
        self.asking.signs_itself = true;
        self
    }

    /// Arm the level alone, without the claim of a level with `#[claim]`: for a program that arms it while another one
    /// works there, whose calls a claim would refuse.
    pub fn without_claim(self) -> Self {
        PreparedArm {
            asking: Asking {
                #[cfg(feature = "hub")]
                claim: None,
                ..self.asking
            },
            ..self
        }
    }

    /// Arm the level. With `#[claim]` on it the claim is taken first, when the connection goes through the ww hub, and
    /// released when the arming ends.
    ///
    /// Dropping the future ends an arming the device already gave.
    ///
    /// No claim is taken for a level of an API mounted in a slot: claims are for the device's own API.
    ///
    /// # Errors
    ///
    /// `InUse` with the other program's name while it has the level or its claim, [Error::User] while this program has
    /// the level armed already, and for a level named by a global trait of a device whose API isn't known.
    pub async fn send(self) -> Result<Armed, Error> {
        let kept = self.asking.take(self.mount).await?;
        Ok(Armed { kept })
    }

    /// Arm the level, block the thread until the answer.
    ///
    /// # Errors
    ///
    /// As [send](Self::send).
    pub fn blocking_send(self) -> Result<Armed, Error> {
        let kept = self.asking.blocking_take(self.mount)?;
        Ok(Armed { kept })
    }

    /// [send](Self::send) as a promise named `name`, for an immediate mode UI. Such a program usually asks for
    /// [auto_ping](Self::auto_ping) too, as it may not draw for longer than the time.
    #[must_use = "dropping a Promise cancels its arming"]
    pub fn promise(self, name: &'static str) -> Promise<Armed> {
        match self.asking.transport_cmd_tx.promises.get() {
            // sent once: trying again is the program's decision
            Ok(runtime) => Promise::spawn(&runtime, name, self.send()),
            Err(e) => Promise::error(e, name),
        }
    }
}

/// A level this program has armed.
///
/// It needs a ping every quarter of [time](Self::time): from the client with [auto_ping](PreparedArm::auto_ping), else
/// from the program, with [alive](Self::alive). It goes on over a new connection that comes within the time.
///
/// Once it is lost, [alive](Self::alive), [check](Self::check) and every call and write at or under the level through
/// this connection fail with [Error::ArmingLost], also those that wait to be sent; reads go on. Arming the level again
/// opens it.
///
/// Dropping it tells the device that the program is lost: the level goes to its safe values. Only
/// [disarm](Self::disarm) says that the program is done.
pub struct Armed {
    kept: KeptLevel,
}

/// The level and the time, never the id.
impl Debug for Armed {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Armed")
            .field("level", &self.kept.name())
            .field("time", &self.time())
            .finish_non_exhaustive()
    }
}

impl Armed {
    /// The time in force: the device waits this long for a ping.
    pub fn time(&self) -> Millis<u32> {
        self.kept.terms().time
    }

    /// Whether the outputs stay on when this program is gone, as a person chose on the device.
    pub fn keeps_going(&self) -> bool {
        self.kept.terms().keeps_going
    }

    /// How often a program that pings itself calls [alive](Self::alive): often enough that two pings in a row may be
    /// lost.
    pub fn ping_every(&self) -> Duration {
        self.kept.sign_every()
    }

    /// Whether the level is armed, as far as this program knows. Sends nothing.
    ///
    /// # Errors
    ///
    /// [Error::ArmingLost] with when and why.
    pub fn check(&self) -> Result<(), Error> {
        self.kept.check()
    }

    /// A ping, for the program's own loop: call it every [ping_every](Self::ping_every). It waits as long at most, and a
    /// lost message or link is no error while the level may still be armed, nor is a ping that another program's claim
    /// keeps out at the ww hub. The answer of a ping that takes longer than that still counts.
    ///
    /// Once the program knows that the arming is lost, this pings no more: it ends what the device may have armed still.
    ///
    /// # Errors
    ///
    /// [Error::ArmingLost] once the arming is lost, or the device's refusal.
    pub async fn alive(&self) -> Result<(), Error> {
        self.kept.alive().await
    }

    /// [alive](Self::alive), blocking the thread.
    ///
    /// # Errors
    ///
    /// As [alive](Self::alive).
    pub fn blocking_alive(&self) -> Result<(), Error> {
        self.kept.blocking_alive()
    }

    /// Stop the pings the client gives with [auto_ping](PreparedArm::auto_ping). The time runs out, unless the program
    /// pings or disarms.
    pub fn stop_pinging(&self) {
        self.kept.stop_signs();
    }

    /// End the arming: [End::Closed] when the program is done, [End::Leave] to keep the outputs as they are. One that is
    /// over already sends nothing: this program may have armed the level again since.
    ///
    /// Dropped before it is sent, or not answered, or refused (a level that must not run without a program refuses
    /// [End::Leave]), the arming ends as a dropped one does: lost.
    pub fn disarm(self, how: End) -> PreparedDisarm {
        PreparedDisarm {
            ending: self.kept.ending(),
            how,
            timeout_override: None,
        }
    }
}

/// The end of an arming, see [Armed::disarm].
#[must_use = "PreparedDisarm ends the arming as lost, unless send() or blocking_send() is used"]
pub struct PreparedDisarm {
    ending: Ending,
    how: End,
    timeout_override: Option<Duration>,
}

impl PreparedDisarm {
    /// Wait this long for the answer instead of the default timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout_override = Some(timeout);
        self
    }

    /// Send it, await its answer (or timeout). The device answers before it writes the safe values.
    ///
    /// # Errors
    ///
    /// [Error::ArmingLost] when the arming ended before, the device's refusal, or the link's.
    pub async fn send(self) -> Result<(), Error> {
        self.ending.shared.may_end()?;
        let level = self.ending.level();
        let (path_kind, kind) = level.speaks.disarm(&level.path_kind, self.how)?;
        let transport = level.transport_cmd_tx.clone();
        let answer = transport
            .send_request(path_kind, kind, self.timeout_override)
            .await?;
        let answer = transport.answer(answer).await??;
        self.ending.ended(&answer)
    }

    /// Send it, block the thread until its answer (or timeout).
    ///
    /// # Errors
    ///
    /// As [send](Self::send).
    pub fn blocking_send(self) -> Result<(), Error> {
        self.ending.shared.may_end()?;
        let level = self.ending.level();
        let (path_kind, kind) = level.speaks.disarm(&level.path_kind, self.how)?;
        let answer =
            level
                .transport_cmd_tx
                .send_request_blocking(path_kind, kind, self.timeout_override)?;
        let answer = answer
            .blocking_recv()
            .map_err(|_| Error::RxDispatcherNotRunning)??;
        self.ending.ended(&answer)
    }
}
