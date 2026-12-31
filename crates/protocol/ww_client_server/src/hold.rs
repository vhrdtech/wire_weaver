//! The terms of an armed level that devices and hosts share, by the names they had when a program held a level with a
//! request of its own.
//!
//! That request ([ExtendedKind](crate::extended::ExtendedKind) number 0) is gone, and devices answer it with
//! [ErrorKind::OperationNotSupported](crate::ErrorKind::OperationNotSupported): a program arms a level through the
//! trait `ww_arming::Arming` (SRV-122).

pub use crate::terms::{
    HOLD_TIME_MIN, HOLDER_NAME_LEN_MAX, HoldRefusal, ItemCount, Millis, WithoutHost, holder_name,
    ser_answer,
};
