//! The roles of a bus, and the bit rates and steps their methods take.

use ww_api::prelude::*;
use ww_si::origins::UnixMicros;
use ww_si::prefix::One;
use ww_si::units::BitPerSecond;
use ww_si::{Fixed, Millis};

use crate::{IdOrigin, NodeId, NodeInfo, UniqueId};

/// One bit rate of a bus, in bits per second.
pub type BitRate = Fixed<BitPerSecond, One, u32>;

/// The bit rates a node uses on its bus.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct BusBitRates {
    /// The arbitration bit rate, the only one of classic CAN.
    pub nominal: BitRate,
    /// The data phase bit rate of CAN FD frames with bit rate switch; none on classic CAN.
    pub data: Option<BitRate>,
}

/// How long a node stays at the bit rates of a switch without [SwitchStep::Keep], or at those of
/// [BusNode::set_bit_rate] without [BusNode::keep_bit_rate], on its own clock from the moment it switched. Then it returns to the bit rates it keeps over reboots.
pub const SWITCH_TRIAL: Millis<u16> = Millis::new(4000);

/// How long a node refuses [BusNode::keep_bit_rate] after [BusNode::set_bit_rate]: one that came at the old bit rates
/// and waited in the node's queue is no proof that the new ones work. Send the first one later than this.
pub const KEEP_WAIT: Millis<u16> = Millis::new(50);

/// A step of a bit-rate switch of the whole bus, after every node staged it with [BusNode::switch_bit_rate].
// --8<-- [start:switch_step]
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    ww_repr = u4,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub enum SwitchStep {
    /// Switch at the time staged. A node already at the new bit rates answers this too: it is there.
    Commit = 0,
    /// Every node is at the new bit rates: keep them over reboots.
    Keep = 1,
    /// The bus doesn't switch: forget the staged switch, or return from it.
    CallOff = 2,
}
// --8<-- [end:switch_step]

// --8<-- [start:roles]
/// The role every node of a Chorus bus serves: its node info, and its configuration by unique id.
///
/// [BusNode::set_node_id] and [BusNode::set_bit_rate] are sent to All and name the node by its [UniqueId]: a node
/// that has no node id yet, or one at the wrong bit rate alone with a host on a bench, takes them too. Every other
/// node ignores them.
#[ww_trait]
#[effect(edit)]
pub trait BusNode {
    /// What the node tells about itself, read by a roll call to All.
    property!(ro info: NodeInfo<'i>);

    /// The node with `unique_id` takes the node id `node` and keeps it over reboots, with who gave it. The allocator
    /// sends it in answer to [Allocator::allocate] with [IdOrigin::Allocated], which a node with a fixed id refuses; a
    /// host sends it with [IdOrigin::Set] to re-address a node. Sessions to the node's old id end. A node that takes
    /// a fixed id listens first whether another board has it, and answers once it uses the id.
    #[effect(edit, persist, reset)]
    fn set_node_id(unique_id: UniqueId, node: NodeId, origin: IdOrigin);

    /// The node with `unique_id` takes the bit rates `rates` on trial, from the end of this message on: without
    /// [BusNode::keep_bit_rate] it returns to those it keeps over reboots after [SWITCH_TRIAL], and at once when it
    /// restarts. It refuses this while it is committed to a switch of the whole bus.
    #[effect(edit, persist, reset)]
    fn set_bit_rate(unique_id: UniqueId, rates: BusBitRates);

    /// Stages a switch of the whole bus to the bit rates `rates`. It is sent to All inside a timed request, whose
    /// time names the switch in [BusNode::switch_step]. It changes nothing by itself: a node that gets no
    /// [SwitchStep::Commit] before that time forgets it. A locked node (CBUS-26) refuses it, so the bus doesn't switch.
    #[effect(edit, reset)]
    fn switch_bit_rate(rates: BusBitRates);

    /// The next step of the switch staged for the shared time `t`, sent to All. A committed node switches at `t` on
    /// trial: without [SwitchStep::Keep] it returns to its old bit rates after [SWITCH_TRIAL]. A node that doesn't
    /// have that switch refuses [SwitchStep::Commit] and [SwitchStep::Keep].
    #[effect(edit, persist, reset)]
    fn switch_step(t: UnixMicros<u64>, step: SwitchStep);

    /// The node with `unique_id` keeps the bit rates `rates` over reboots, which it has on trial since
    /// [BusNode::set_bit_rate]. Sent at the new bit rates: that it arrives is the proof that they work. A node that
    /// doesn't have them on trial, or has them for less than [KEEP_WAIT], refuses it.
    #[effect(edit, persist, reset)]
    fn keep_bit_rate(unique_id: UniqueId, rates: BusBitRates);
}

/// The role that hands out node ids to the nodes of a bus that have none, served by the host or by one node.
///
/// It keeps a table from unique id to node id, so a board gets the same node id each time it asks.
#[ww_trait]
#[effect(edit)]
pub trait Allocator {
    /// A node without a node id asks for one, from an anonymous source address to the allocator address, with no
    /// reply. The allocator answers with [BusNode::set_node_id] to All. `preferred` is the id the node had last,
    /// if it knows one.
    fn allocate(unique_id: UniqueId, preferred: Option<NodeId>);

    /// The board `unique_id` has the fixed id `node`, and another board uses it. The board sends nothing as `node` and
    /// repeats this from an anonymous source address every 1 to 2.05 s, with no reply, until a person gives it another
    /// id with [BusNode::set_node_id].
    fn id_conflict(unique_id: UniqueId, node: NodeId);
}
// --8<-- [end:roles]
