//! Test API of `tests/tx_waits`: a CAN node that shows how long its frames wait (TR-50).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;

// --8<-- [start:mount]
/// A node on one CAN bus.
#[ww_api_root]
pub trait CanNode {
    /// How long the node's frames wait before they go on the bus.
    #[optional]
    ww_impl!(tx_waits: ww_chorus_api::TxWaits);
}
// --8<-- [end:mount]
