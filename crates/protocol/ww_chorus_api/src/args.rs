//! The arguments of the roles' methods as a request's `args` holds them, the same struct `ww_codegen!` generates
//! for each method: a node serves the roles itself, without generated dispatch, and the allocator builds its
//! answer from them. `tests/it/roles.rs` of `ww_chorus` checks them against the generated server.

use ww_api::prelude::*;
use ww_si::origins::UnixMicros;

use crate::*;

/// The items of [BusNode] by resource index, as a request's path names them (a raw protocol field).
pub mod bus_node {
    /// [BusNode::info](super::super::BusNode::info).
    pub const INFO: u32 = 0;
    /// [BusNode::set_node_id](super::super::BusNode::set_node_id).
    pub const SET_NODE_ID: u32 = 1;
    /// [BusNode::set_bit_rate](super::super::BusNode::set_bit_rate).
    pub const SET_BIT_RATE: u32 = 2;
    /// [BusNode::switch_bit_rate](super::super::BusNode::switch_bit_rate).
    pub const SWITCH_BIT_RATE: u32 = 3;
    /// [BusNode::switch_step](super::super::BusNode::switch_step).
    pub const SWITCH_STEP: u32 = 4;
    /// [BusNode::keep_bit_rate](super::super::BusNode::keep_bit_rate).
    pub const KEEP_BIT_RATE: u32 = 5;
}

/// The items of [Allocator] by resource index (a raw protocol field).
pub mod allocator {
    /// [Allocator::allocate](super::super::Allocator::allocate).
    pub const ALLOCATE: u32 = 0;
    /// [Allocator::id_conflict](super::super::Allocator::id_conflict).
    pub const ID_CONFLICT: u32 = 1;
}

/// [BusNode::set_node_id]'s arguments.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct SetNodeIdArgs {
    pub unique_id: UniqueId,
    pub node: NodeId,
    pub origin: IdOrigin,
}

/// [BusNode::set_bit_rate]'s arguments, and those of [BusNode::keep_bit_rate].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct SetBitRateArgs {
    pub unique_id: UniqueId,
    pub rates: BusBitRates,
}

/// [BusNode::switch_bit_rate]'s arguments.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct SwitchBitRateArgs {
    pub rates: BusBitRates,
}

/// [BusNode::switch_step]'s arguments.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct SwitchStepArgs {
    pub t: UnixMicros<u64>,
    pub step: SwitchStep,
}

/// [Allocator::allocate]'s arguments.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct AllocateArgs {
    pub unique_id: UniqueId,
    pub preferred: Option<NodeId>,
}

/// [Allocator::id_conflict]'s arguments.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct IdConflictArgs {
    pub unique_id: UniqueId,
    pub node: NodeId,
}
