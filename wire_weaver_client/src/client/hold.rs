//! Holds on trait levels (SRV-118): a program takes a level, gives signs of life, and the device brings the level to
//! its safe state when they stop. See [Commander::prepare_hold](crate::Commander::prepare_hold).

use crate::Error;
use crate::event_loop::commander::TransportCommander;
use std::fmt::Debug;
use std::marker::PhantomData;
use std::time::Duration;
use wire_weaver::prelude::DeserializeShrinkWrapOwned;
use wire_weaver::shrink_wrap::UNib32;
use ww_client_server::hold::{
    HoldDescriptionOwned, HoldEnd, HoldGranted, HoldOpOwned, HoldStateOwned, HoldToken, Millis,
};
use ww_client_server::{PathKindOwned, RequestKindOwned};

/// One [HoldOpOwned] for a level, answered with a `T`.
#[must_use = "PreparedHoldOp does nothing, unless send() or blocking_send() is used"]
pub struct PreparedHoldOp<T> {
    pub(crate) transport_cmd_tx: TransportCommander,
    pub(crate) path_kind: Result<PathKindOwned, Error>,
    pub(crate) op: HoldOpOwned,
    pub(crate) timeout_override: Option<Duration>,
    pub(crate) _phantom: PhantomData<T>,
}

impl<T: DeserializeShrinkWrapOwned + Debug> PreparedHoldOp<T> {
    /// Wait this long for the answer instead of the default timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout_override = Some(timeout);
        self
    }

    /// Send it, await its answer (or timeout).
    ///
    /// # Errors
    ///
    /// The device's refusal, [Error::Common] or [Error::RemoteError], or the link's.
    pub async fn send(self) -> Result<T, Error> {
        let kind = RequestKindOwned::Hold {
            op: Box::new(self.op),
        };
        let answer = self
            .transport_cmd_tx
            .send_request(self.path_kind?, kind, self.timeout_override)
            .await?;
        let answer = answer.await.map_err(|_| Error::RxDispatcherNotRunning)??;
        Ok(T::from_ww_bytes_owned(&answer)?)
    }

    /// Send it, block the thread until its answer (or timeout).
    ///
    /// # Errors
    ///
    /// As [send](Self::send).
    pub fn blocking_send(self) -> Result<T, Error> {
        let kind = RequestKindOwned::Hold {
            op: Box::new(self.op),
        };
        let answer = self.transport_cmd_tx.send_request_blocking(
            self.path_kind?,
            kind,
            self.timeout_override,
        )?;
        let answer = answer
            .blocking_recv()
            .map_err(|_| Error::RxDispatcherNotRunning)??;
        Ok(T::from_ww_bytes_owned(&answer)?)
    }
}

/// A hold to take, see [Commander::prepare_hold](crate::Commander::prepare_hold).
#[must_use = "PreparedHold does nothing, unless take() or blocking_take() is used"]
pub struct PreparedHold {
    pub(crate) transport_cmd_tx: TransportCommander,
    pub(crate) path_kind: Result<PathKindOwned, Error>,
    pub(crate) who: String,
    pub(crate) time: Option<Millis<u32>>,
}

/// The level a hold is on, and how to reach it.
struct Level {
    transport_cmd_tx: TransportCommander,
    path_kind: PathKindOwned,
}

impl Level {
    fn op<T>(&self, op: HoldOpOwned) -> PreparedHoldOp<T> {
        PreparedHoldOp {
            transport_cmd_tx: self.transport_cmd_tx.clone(),
            path_kind: Ok(self.path_kind.clone()),
            op,
            timeout_override: None,
            _phantom: PhantomData,
        }
    }
}

impl PreparedHold {
    /// Ask for this hold time instead of the author's. The device cuts a longer one to what the level allows,
    /// [Hold::time] is the one in force.
    pub fn time(mut self, time: Millis<u32>) -> Self {
        self.time = Some(time);
        self
    }

    /// What the level does at each event, and who holds it. Takes nothing.
    pub fn describe(self) -> PreparedHoldOp<HoldDescriptionOwned> {
        PreparedHoldOp {
            transport_cmd_tx: self.transport_cmd_tx,
            path_kind: self.path_kind,
            op: HoldOpOwned::Describe,
            timeout_override: None,
            _phantom: PhantomData,
        }
    }

    /// The level, a new token and the request that takes the hold with it.
    fn request(self) -> Result<(Level, HoldToken, PreparedHoldOp<HoldGranted>), Error> {
        let level = Level {
            transport_cmd_tx: self.transport_cmd_tx,
            path_kind: self.path_kind?,
        };
        let token = HoldToken::from_random(crate::adopt::random_id());
        let take = level.op(HoldOpOwned::Take {
            token,
            time: self.time.map(|time| Millis::new(UNib32(time.get()))),
            who: self.who,
        });
        Ok((level, token, take))
    }

    /// Take the hold.
    ///
    /// # Errors
    ///
    /// `InUse` with the holder's name while another program has it, `OperationNotSupported` from a level without a
    /// hold and from a device that knows none.
    pub async fn take(self) -> Result<Hold, Error> {
        let (level, token, take) = self.request()?;
        let granted = take.send().await?;
        Ok(Hold::new(level, token, granted))
    }

    /// Take the hold, block the thread until the answer.
    ///
    /// # Errors
    ///
    /// As [take](Self::take).
    pub fn blocking_take(self) -> Result<Hold, Error> {
        let (level, token, take) = self.request()?;
        let granted = take.blocking_send()?;
        Ok(Hold::new(level, token, granted))
    }
}

/// A hold this program has. The program gives the signs of life itself, with [feed](Self::feed) every third of
/// [time](Self::time).
///
/// Dropping it sends nothing: the device then takes this program for lost once the time is over.
pub struct Hold {
    level: Level,
    token: HoldToken,
    time: Millis<u32>,
}

impl Hold {
    fn new(level: Level, token: HoldToken, granted: HoldGranted) -> Self {
        Hold {
            level,
            token,
            time: Millis::new(granted.time.get().0),
        }
    }

    /// The hold time in force.
    pub fn time(&self) -> Millis<u32> {
        self.time
    }

    /// A sign of life. The answer says whether the hold is still open.
    pub fn feed(&self) -> PreparedHoldOp<HoldStateOwned> {
        self.level.op(HoldOpOwned::Feed { token: self.token })
    }

    /// End the hold.
    pub fn end(self, how: HoldEnd) -> PreparedHoldOp<HoldStateOwned> {
        self.level.op(HoldOpOwned::End {
            token: self.token,
            how,
        })
    }
}
