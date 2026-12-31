//! Discovery's requests as a host or an allocator writes them: each into one buffer, the arguments in its second
//! half, the message in its first. A request that doesn't fit gives `None`; 96 bytes hold any of them.

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_chorus_api::args::{
    SetBitRateArgs, SetNodeIdArgs, SwitchBitRateArgs, SwitchStepArgs, bus_node,
};
use ww_chorus_api::{BusBitRates, IdOrigin, NodeId, SwitchStep, UniqueId};
use ww_client_server::ResourceIndex;
use ww_si::origins::UnixMicros;

use super::BUS_NODE_GID;
use crate::{ChorusMessage, ChorusTarget};

fn bus_node_item(item: u32) -> ChorusTarget<'static> {
    ChorusTarget::Item {
        trait_gid: BUS_NODE_GID,
        item: ResourceIndex::new(UNib32(item)),
    }
}

/// A call of a [ww_chorus_api::BusNode] method with `args`, written after them into `buf`.
fn call<'b>(
    seq: UNib32,
    item: u32,
    args: &impl SerializeShrinkWrap,
    buf: &'b mut [u8],
) -> Option<&'b [u8]> {
    let (head, tail) = buf.split_at_mut(buf.len() / 2);
    let args = args.to_ww_bytes(tail).ok()?;
    ChorusMessage::Call {
        seq,
        target: bus_node_item(item),
        args: TailBytes(args),
    }
    .to_ww_bytes(head)
    .ok()
}

/// A roll call ([ww_chorus_api::BusNode::info]): every node reached answers with its [ww_chorus_api::NodeInfo].
pub fn read_info(seq: UNib32, buf: &mut [u8]) -> Option<&[u8]> {
    ChorusMessage::Read {
        seq,
        target: bus_node_item(bus_node::INFO),
    }
    .to_ww_bytes(buf)
    .ok()
}

/// [ww_chorus_api::BusNode::set_node_id], sent to All: the node with `unique_id` takes `node`, given by
/// `origin`.
pub fn set_node_id(
    seq: UNib32,
    unique_id: UniqueId,
    node: NodeId,
    origin: IdOrigin,
    buf: &mut [u8],
) -> Option<&[u8]> {
    call(
        seq,
        bus_node::SET_NODE_ID,
        &SetNodeIdArgs {
            unique_id,
            node,
            origin,
        },
        buf,
    )
}

/// [ww_chorus_api::BusNode::set_bit_rate], sent to All: the node with `unique_id` tries `rates`, until
/// [keep_bit_rate].
pub fn set_bit_rate(
    seq: UNib32,
    unique_id: UniqueId,
    rates: BusBitRates,
    buf: &mut [u8],
) -> Option<&[u8]> {
    call(
        seq,
        bus_node::SET_BIT_RATE,
        &SetBitRateArgs { unique_id, rates },
        buf,
    )
}

/// [ww_chorus_api::BusNode::keep_bit_rate], sent to All at the new bit rates: the node with `unique_id` keeps `rates`.
/// Send it later than [KEEP_WAIT](ww_chorus_api::KEEP_WAIT) after [set_bit_rate].
pub fn keep_bit_rate(
    seq: UNib32,
    unique_id: UniqueId,
    rates: BusBitRates,
    buf: &mut [u8],
) -> Option<&[u8]> {
    call(
        seq,
        bus_node::KEEP_BIT_RATE,
        &SetBitRateArgs { unique_id, rates },
        buf,
    )
}

/// [ww_chorus_api::BusNode::switch_bit_rate] at the shared time `t` ([ChorusMessage::At]), sent to All: each node
/// answers `seq` when it staged the switch, which changes nothing until [switch_step] commits it.
pub fn switch_bit_rate_at(
    seq: UNib32,
    t: UnixMicros<u64>,
    rates: BusBitRates,
    buf: &mut [u8],
) -> Option<&[u8]> {
    let (head, tail) = buf.split_at_mut(buf.len() / 2);
    let args = SwitchBitRateArgs { rates }.to_ww_bytes(tail).ok()?;
    let inner = ChorusMessage::Call {
        seq: UNib32(0),
        target: bus_node_item(bus_node::SWITCH_BIT_RATE),
        args: TailBytes(args),
    };
    ChorusMessage::At {
        seq,
        t,
        inner: RefBox::new(&inner),
    }
    .to_ww_bytes(head)
    .ok()
}

/// [ww_chorus_api::BusNode::switch_step], sent to All: the next step of the switch staged for the shared time `t`.
pub fn switch_step(
    seq: UNib32,
    t: UnixMicros<u64>,
    step: SwitchStep,
    buf: &mut [u8],
) -> Option<&[u8]> {
    call(seq, bus_node::SWITCH_STEP, &SwitchStepArgs { t, step }, buf)
}
