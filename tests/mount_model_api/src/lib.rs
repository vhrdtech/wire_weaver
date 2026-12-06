//! The template of a model built at run time (SRV-92): `tests/mount_module` decodes [SETTINGS_BUNDLE], changes a
//! property's name and doc, and serves the result at a mount slot through `ww_device::mount::ModelModule`.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::{Centi, Milli};
use ww_si::units::{Ratio, Second};
use ww_si::{Fixed, Range};

// `SETTINGS_BUNDLE`, the model with docs and every dependency type in line (API-73)
ww_codegen!(crate::Settings, bundle = "with_docs");

// --8<-- [start:root]
#[ww_api_root]
#[effect(edit)]
pub trait Settings {
    /// Duty cycle of the motors.
    property!(rw duty: Fixed<Ratio, Centi, u8, Range<0, 100>>);
    /// Time the last run took.
    property!(ro run_time: Fixed<Second, Milli, u16>);
    /// Starts a run when written.
    property!(wo start: bool);
}
// --8<-- [end:root]
