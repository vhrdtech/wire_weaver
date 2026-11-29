//! One door lock API used two ways (CLT-57): [visit] is written once against the [DoorLock] trait and runs against
//! [LocalDoorLock], a plain struct called directly (no server, no serialization, no channel), and against
//! [client::DoorLockClient], the generated client talking to a device or service.
//!
//! [server::DoorLockServer] shows the other direction (SRV-49): `serve_trait` generates every handler, each
//! forwarding to one shared [LocalDoorLock], served to many clients on `wire_weaver_server`, so the logic is written
//! once and served remotely when needed.
//!
//! The lock's doors are a resource array of a nested level, addressed by index or by name (CLT-58):
//! [LocalDoorLock] hands out a [LocalDoor] by reference, the client its level struct, and both implement [Door].

mod locked;
pub mod server;

use crate::locked::Locked;
use door_lock_api::{
    AutoLock, Door, DoorLock, DoorLockDyn, DoorNameOwned, LockError, LockEvent, PinCode,
    StatusOwned,
};
use futures_lite::StreamExt;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::broadcast;
use wire_weaver::call::{CallError, Error, ErrorKind, ItemStream, item_stream};
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::{CallContext, Peer, Priority, ValidIndicesOwned};
use ww_keyed::KeyEvent;
use ww_si::Millis;

/// The code that unlocks the example's doors.
pub const CODE: PinCode = PinCode(2468);

/// The names of the doors, in index order.
pub const DOORS: [&str; 2] = ["front", "garage"];

/// How many [LockEvent]s a listener may fall behind before its stream reports `Overloaded`.
const EVENTS_QUEUE_LEN_MAX: usize = 16;

// --8<-- [start:local_struct]
/// The door lock in this process: a plain struct implementing [DoorLock].
pub struct LocalDoorLock {
    name: String,
    /// Shared with the doors: a door can't open while it is set.
    locked: Arc<AtomicBool>,
    auto_lock: Mutex<AutoLock>,
    events: broadcast::Sender<LockEvent>,
    doors: Vec<LocalDoor>,
}

/// A door of [LocalDoorLock], implementing [Door].
pub struct LocalDoor {
    locked: Arc<AtomicBool>,
    open: AtomicBool,
}
// --8<-- [end:local_struct]

impl LocalDoorLock {
    /// A locked lock named `name` with the doors of [DOORS], all closed.
    pub fn new(name: &str) -> Self {
        let locked = Arc::new(AtomicBool::new(true));
        Self {
            name: name.to_owned(),
            locked: locked.clone(),
            auto_lock: Mutex::new(AutoLock::bounded(10)),
            events: broadcast::channel(EVENTS_QUEUE_LEN_MAX).0,
            doors: DOORS
                .iter()
                .map(|_| LocalDoor {
                    locked: locked.clone(),
                    open: AtomicBool::new(false),
                })
                .collect(),
        }
    }

    fn set_locked(&self, locked: bool) {
        self.locked.store(locked, Ordering::Release);
        let event = if locked {
            LockEvent::Locked
        } else {
            LockEvent::Unlocked
        };
        // nobody listening is fine
        let _ = self.events.send(event);
    }
}

// --8<-- [start:local_door]
impl Door for LocalDoor {
    async fn open(&self, _cx: &CallContext) -> Result<(), CallError<LockError>> {
        if self.locked.load(Ordering::Acquire) {
            return Err(CallError::Api(LockError::Locked));
        }
        self.open.store(true, Ordering::Release);
        Ok(())
    }

    async fn close(&self, _cx: &CallContext) -> Result<(), Error> {
        self.open.store(false, Ordering::Release);
        Ok(())
    }

    async fn read_is_open(&self, _cx: &CallContext) -> Result<bool, Error> {
        Ok(self.open.load(Ordering::Acquire))
    }
}
// --8<-- [end:local_door]

impl DoorLock for LocalDoorLock {
    // --8<-- [start:accessor]
    type Door<'a> = &'a LocalDoor;

    fn door(&self, index: u32) -> Result<&LocalDoor, Error> {
        // the same error a device answers for an index past its array
        self.doors
            .get(index as usize)
            .ok_or_else(|| ErrorKind::BadIndex.into())
    }

    async fn door_valid_indices(&self, _cx: &CallContext) -> Result<ValidIndicesOwned, Error> {
        Ok(ValidIndicesOwned::Range(
            UNib32(0)..UNib32(DOORS.len() as u32),
        ))
    }
    // --8<-- [end:accessor]

    // --8<-- [start:keys]
    async fn door_index_of(
        &self,
        _cx: &CallContext,
        key: DoorNameOwned,
    ) -> Result<Option<u32>, Error> {
        Ok(DOORS
            .iter()
            .position(|name| *name == key.0)
            .map(|i| i as u32))
    }

    async fn door_key(&self, _cx: &CallContext, index: u32) -> Result<DoorNameOwned, Error> {
        let name = DOORS.get(index as usize).ok_or(ErrorKind::BadIndex)?;
        Ok(DoorNameOwned((*name).to_owned()))
    }

    async fn door_keys(
        &self,
        _cx: &CallContext,
    ) -> Result<ItemStream<KeyEvent<u32, DoorNameOwned>>, Error> {
        // the doors never change: every one appears once, then the stream ends
        let added = DOORS.iter().enumerate().map(|(index, name)| {
            Ok(KeyEvent::Added {
                index: index as u32,
                key: DoorNameOwned((*name).to_owned()),
            })
        });
        Ok(item_stream(futures_lite::stream::iter(added)))
    }
    // --8<-- [end:keys]

    // --8<-- [start:unlock]
    async fn unlock(&self, cx: &CallContext, code: PinCode) -> Result<(), CallError<LockError>> {
        // a policy reads who asked, the same behind a server and in the same process
        if let Peer::Addr(addr) = cx.peer {
            return Err(Error::denied(format!("{addr}: no unlocking over the network")).into());
        }
        if code != CODE {
            let _ = self.events.send(LockEvent::WrongCode);
            return Err(CallError::Api(LockError::WrongCode));
        }
        self.set_locked(false);
        Ok(())
    }
    // --8<-- [end:unlock]

    async fn lock(&self, _cx: &CallContext) -> Result<(), Error> {
        self.set_locked(true);
        Ok(())
    }

    async fn status(&self, _cx: &CallContext) -> Result<StatusOwned, Error> {
        Ok(StatusOwned {
            name: self.name.clone(),
            locked: self.locked.load(Ordering::Acquire),
            auto_lock: *self.auto_lock.locked(),
        })
    }

    async fn read_auto_lock(&self, _cx: &CallContext) -> Result<AutoLock, Error> {
        Ok(*self.auto_lock.locked())
    }

    async fn write_auto_lock(&self, _cx: &CallContext, auto_lock: AutoLock) -> Result<(), Error> {
        *self.auto_lock.locked() = auto_lock;
        Ok(())
    }

    // --8<-- [start:events]
    async fn events(&self, _cx: &CallContext) -> Result<ItemStream<LockEvent>, Error> {
        let rx = self.events.subscribe();
        Ok(item_stream(futures_lite::stream::unfold(
            rx,
            |mut rx| async move {
                match rx.recv().await {
                    Ok(event) => Some((Ok(event), rx)),
                    Err(broadcast::error::RecvError::Closed) => None,
                    // fell behind: the queue was full, as a device stream's queue on the host can be
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        Some((Err(ErrorKind::Overloaded.into()), rx))
                    }
                }
            },
        )))
    }
    // --8<-- [end:events]
}

/// What [visit] saw.
#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    /// The wrong code was refused with the API's own error.
    pub wrong_code: bool,
    /// The front door stood open after `open`.
    pub front_opened: bool,
    /// The front door refused to open once the lock was locked again.
    pub refused_while_locked: bool,
    /// A door past the end answered `BadIndex`.
    pub no_such_door: bool,
    /// The lock's state at the end.
    pub status: StatusOwned,
    /// The first three events: a wrong code, the unlock and the lock.
    pub events: Vec<LockEvent>,
}

// --8<-- [start:visit]
/// The call site, written once: the same code drives a [LocalDoorLock] and a remote lock.
pub async fn visit(
    lock: &impl DoorLock,
    cx: &CallContext,
) -> Result<Report, Box<dyn std::error::Error>> {
    let mut events = lock.events(cx).await?;
    let wrong_code = matches!(
        lock.unlock(cx, PinCode(1111)).await,
        Err(CallError::Api(LockError::WrongCode))
    );
    lock.unlock(cx, CODE).await?;
    lock.write_auto_lock(cx, AutoLock::bounded(30)).await?;

    let front = lock
        .door_by(cx, DoorNameOwned("front".into()))
        .await?
        .ok_or("no front door")?;
    front.open(cx).await?;
    let front_opened = front.read_is_open(cx).await?;
    front.close(cx).await?;
    lock.lock(cx).await?;
    let refused_while_locked =
        matches!(front.open(cx).await, Err(CallError::Api(LockError::Locked)));
    // --8<-- [end:visit]

    // a local lock refuses the index at once, a remote one when the call reaches it
    let past_the_end = match lock.door(DOORS.len() as u32) {
        Ok(door) => door.read_is_open(cx).await.map(|_| ()),
        Err(e) => Err(e),
    };
    let no_such_door = past_the_end.is_err_and(|e| e.kind() == ErrorKind::BadIndex);
    let status = lock.status(cx).await?;
    let mut seen = vec![];
    for _ in 0..3 {
        match events.next().await {
            Some(event) => seen.push(event?),
            None => break,
        }
    }
    Ok(Report {
        wrong_code,
        front_opened,
        refused_while_locked,
        no_such_door,
        status,
        events: seen,
    })
}

/// What a caller does after [try_unlock].
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The doors are unlocked.
    Unlocked,
    /// Ask for the code again.
    WrongCode,
    /// The lock couldn't be reached; try again later.
    TryLater,
}

// --8<-- [start:match]
/// Unlocks with `code`, sorting the errors a caller acts on from the ones it passes up.
pub async fn try_unlock(
    lock: &impl DoorLock,
    cx: &CallContext,
    code: PinCode,
) -> Result<Outcome, CallError<LockError>> {
    match lock.unlock(cx, code).await {
        Ok(()) => Ok(Outcome::Unlocked),
        Err(CallError::Api(LockError::WrongCode)) => Ok(Outcome::WrongCode),
        Err(e) if e.kind() == Some(ErrorKind::Unavailable) => Ok(Outcome::TryLater),
        Err(e) => Err(e),
    }
}
// --8<-- [end:match]

// --8<-- [start:urgent]
/// Locks every door at once: an urgent call, given up after 200 ms.
pub async fn lock_now(lock: &impl DoorLock) -> Result<(), Error> {
    let cx = CallContext::local()
        .with_priority(Priority::URGENT)
        .with_deadline(Millis::new(200));
    lock.lock(&cx).await
}
// --8<-- [end:urgent]

// --8<-- [start:pick]
/// The lock in this process, or the one `client` reaches: either is a [DoorLockDyn], picked at run time.
pub fn pick(client: Option<client::DoorLockClient>) -> Arc<dyn DoorLockDyn> {
    match client {
        Some(client) => Arc::new(client),
        None => Arc::new(LocalDoorLock::new("local")),
    }
}
// --8<-- [end:pick]

/// The generated client, which implements [DoorLock] as well.
pub mod client {
    use wire_weaver_client::{ClientConfig, Commander, WwClient};

    /// A client of the door lock.
    pub struct DoorLockClient {
        pub cmd: Commander,
    }

    impl WwClient for DoorLockClient {
        fn default_config() -> ClientConfig {
            ClientConfig::default()
        }

        fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
            Ok(Self { cmd })
        }
    }

    // --8<-- [start:client]
    mod api_client {
        wire_weaver::ww_codegen!(
            door_lock_api :: DoorLockApi for super::DoorLockClient,
            client = "std_client",
            impl_local_trait = "door_lock_api::DoorLock",
        );
    }
    // --8<-- [end:client]
}

#[cfg(test)]
mod tests;
