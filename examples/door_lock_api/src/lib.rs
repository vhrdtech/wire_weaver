//! API of the door lock example: a lock with doors, used through a device with the generated client and in the same
//! process by a plain struct, with one call site generic over the [DoorLock] trait generated below (CLT-57). Its doors
//! are a resource array of a nested level, addressed by index or by name, with a trait of their own, [Door]
//! (CLT-58).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::One;
use ww_si::units::Second;
use ww_si::{Fixed, Range};

// --8<-- [start:root]
/// A door lock with doors.
#[ww_api_root]
pub trait DoorLockApi {
    /// Unlocks every door when `code` is right; refused when the call comes over the network
    #[effect(edit)]
    fn unlock(code: PinCode) -> Result<(), LockError>;
    /// Locks every door
    #[effect(edit)]
    fn lock();
    /// The lock's name and state
    #[effect(read)]
    fn status() -> Status<'i>;
    /// How long the doors stay unlocked after `unlock`
    #[effect(edit)]
    property!(rw auto_lock: Fixed<Second, One, u16, Range<1, 600>>);
    /// Every lock, unlock and refused code
    stream!(events: LockEvent);
    /// The doors, by index
    ww_impl!(door[]: DoorApi);
    /// The doors, by name
    keyed!(door by DoorName<'i>);
}
// --8<-- [end:root]

// --8<-- [start:door]
/// One door: its local trait is named here, and generated with the root's.
#[ww_trait(local = "Door")]
pub trait DoorApi {
    /// Opens the door; `Err(LockError::Locked)` while the lock is locked
    #[effect(edit)]
    fn open() -> Result<(), LockError>;
    /// Closes the door
    #[effect(edit)]
    fn close();
    /// Whether the door stands open
    property!(ro is_open: bool);
}
// --8<-- [end:door]

/// How long the doors stay unlocked: 1 s to 10 min in steps of 1 s.
pub type AutoLock = Fixed<Second, One, u16, Range<1, 600>>;

/// The code that unlocks the doors.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct PinCode(pub u32);

/// What names a door, whatever its index.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone, PartialEq, Eq))]
pub struct DoorName<'i>(pub &'i str);

/// The lock's name and state.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, PartialEq, Eq, Clone))]
pub struct Status<'i> {
    pub name: &'i str,
    pub locked: bool,
    pub auto_lock: AutoLock,
}

/// What happened to the lock.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, Clone, Copy, PartialEq, Eq), ww_repr = u4)]
pub enum LockEvent {
    Locked,
    Unlocked,
    WrongCode,
}

// --8<-- [start:error]
/// Why the lock refused.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Eq), ww_repr = u4)]
pub enum LockError {
    /// The code is not the lock's.
    WrongCode,
    /// The door can't open while the lock is locked.
    Locked,
}

ww_api::api_error!(LockError);
// --8<-- [end:error]

impl core::fmt::Display for LockError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            LockError::WrongCode => write!(f, "wrong code"),
            LockError::Locked => write!(f, "the lock is locked"),
            LockError::Unknown(n) => write!(f, "unknown error {n}"),
        }
    }
}

impl core::error::Error for LockError {}

// --8<-- [start:local]
/// `DoorLock`, the API as an async trait, and `DoorLockDyn` for trait objects; `Door` and `DoorDyn` for its doors;
/// `DoorLockPromises`, the promise client for an immediate mode UI (CLT-102).
#[cfg(feature = "local")]
mod local {
    wire_weaver::ww_codegen!(
        crate::DoorLockApi,
        local_trait = "DoorLock",
        promise_client = "DoorLockPromises",
    );
}
#[cfg(feature = "local")]
pub use local::{Door, DoorDyn, DoorLock, DoorLockDyn, DoorLockPromises};
// --8<-- [end:local]
