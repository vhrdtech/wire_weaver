//! The calls of the trait as they are on the wire, for the libraries that make them or look into them: a client, a hub
//! and a device's table. A program uses its generated client.

#[cfg(feature = "std")]
use crate::TakeOwned;
use crate::{ArmId, End, Take};
use ww_api::prelude::*;

/// The item id of [Arming::arm](crate::Arming::arm).
pub const ARM: u32 = 0;
/// The item id of [Arming::ping](crate::Arming::ping).
pub const PING: u32 = 1;
/// The item id of [Arming::disarm](crate::Arming::disarm).
pub const DISARM: u32 = 2;

/// The arguments of [Arming::arm](crate::Arming::arm).
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct ArmArgs<'i> {
    /// The secret of the program.
    pub id: ArmId,
    /// Its terms.
    pub take: Take<'i>,
}

/// The arguments of [Arming::ping](crate::Arming::ping).
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq)
)]
pub struct PingArgs {
    /// The secret of the program.
    pub id: ArmId,
}

/// The arguments of [Arming::disarm](crate::Arming::disarm).
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq)
)]
pub struct DisarmArgs {
    /// The secret of the program.
    pub id: ArmId,
    /// How its arming ends.
    pub how: End,
}
