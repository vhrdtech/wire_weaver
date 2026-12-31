//! The roles' argument structs of `ww_chorus_api::args` are what `ww_codegen!` reads: a request built from them
//! reaches the generated server's handler with the same values, at the item their resource index names.

use std::sync::{Arc, Mutex};

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_chorus::ww_chorus_api::args::{
    AllocateArgs, IdConflictArgs, SetBitRateArgs, SetNodeIdArgs, SwitchBitRateArgs, SwitchStepArgs,
    allocator, bus_node,
};
use ww_chorus::ww_chorus_api::{
    BitRate, BusBitRates, IdOrigin, NodeId, NodeInfo, SwitchStep, UniqueId,
};
use ww_client_server::{Event, PathKind, Request, RequestKind};
use ww_si::origins::UnixMicros;

#[derive(Debug, PartialEq)]
enum Called {
    SetNodeId(UniqueId, NodeId, IdOrigin),
    SetBitRate(UniqueId, BusBitRates),
    KeepBitRate(UniqueId, BusBitRates),
    SwitchBitRate(BusBitRates),
    SwitchStep(u64, SwitchStep),
    Allocate(UniqueId, Option<NodeId>),
    IdConflict(UniqueId, NodeId),
}

#[derive(Default)]
pub struct Node {
    called: Arc<Mutex<Vec<Called>>>,
}

impl Node {
    fn get_info(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<NodeInfo<'_>, CommonError<'_>> {
        Unimplemented.into()
    }

    fn set_node_id(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        unique_id: UniqueId,
        node: NodeId,
        origin: IdOrigin,
    ) -> RpcResult<()> {
        self.called
            .lock()
            .unwrap()
            .push(Called::SetNodeId(unique_id, node, origin));
        RpcResult::Ready(())
    }

    fn set_bit_rate(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        unique_id: UniqueId,
        rates: BusBitRates,
    ) -> RpcResult<()> {
        self.called
            .lock()
            .unwrap()
            .push(Called::SetBitRate(unique_id, rates));
        RpcResult::Ready(())
    }

    fn keep_bit_rate(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        unique_id: UniqueId,
        rates: BusBitRates,
    ) -> RpcResult<()> {
        self.called
            .lock()
            .unwrap()
            .push(Called::KeepBitRate(unique_id, rates));
        RpcResult::Ready(())
    }

    fn switch_bit_rate(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        rates: BusBitRates,
    ) -> RpcResult<()> {
        self.called
            .lock()
            .unwrap()
            .push(Called::SwitchBitRate(rates));
        RpcResult::Ready(())
    }

    fn switch_step(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        t: UnixMicros<u64>,
        step: SwitchStep,
    ) -> RpcResult<()> {
        self.called
            .lock()
            .unwrap()
            .push(Called::SwitchStep(t.raw(), step));
        RpcResult::Ready(())
    }
}

#[derive(Default)]
pub struct Allocator {
    called: Arc<Mutex<Vec<Called>>>,
}

impl Allocator {
    fn allocate(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        unique_id: UniqueId,
        preferred: Option<NodeId>,
    ) -> RpcResult<()> {
        self.called
            .lock()
            .unwrap()
            .push(Called::Allocate(unique_id, preferred));
        RpcResult::Ready(())
    }

    fn id_conflict(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        unique_id: UniqueId,
        node: NodeId,
    ) -> RpcResult<()> {
        self.called
            .lock()
            .unwrap()
            .push(Called::IdConflict(unique_id, node));
        RpcResult::Ready(())
    }
}

mod node_impl {
    wire_weaver::ww_codegen!(
        ww_chorus_api :: BusNode for super::Node,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        property_model = "_=get_set",
    );
}

mod allocator_impl {
    wire_weaver::ww_codegen!(
        ww_chorus_api :: Allocator for super::Allocator,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
    );
}

/// The bytes of a call to the item at `index` with `args`.
fn call(index: u32, args: &[u8], buf: &mut [u8]) -> Vec<u8> {
    let request = Request {
        seq: wire_weaver::shrink_wrap::UVlq32Backfill(1),
        priority: ww_client_server::Priority::NORMAL.to_wire(),
        context: None,
        path_kind: PathKind::Absolute {
            path: RefVec::Slice {
                slice: &ww_client_server::resource_path([index]),
            },
        },
        kind: RequestKind::Call {
            args: TailBytes(args),
        },
    };
    request.to_ww_bytes(buf).unwrap().to_vec()
}

fn run(
    process: impl FnOnce(
        &[u8],
        &mut [u8],
        &mut wire_weaver::EventQueue<'_, wire_weaver::NoopRawMutex>,
    ) -> Vec<u8>,
    request: &[u8],
) {
    let mut scratch = [0u8; 256];
    let mut queue_buf = [0u8; 256];
    let buffer = wire_weaver::EventBuffer::<wire_weaver::NoopRawMutex>::new(&mut queue_buf);
    let mut out = buffer.queue();
    let event = process(request, &mut scratch, &mut out);
    let event = Event::from_ww_bytes(&event).unwrap();
    assert!(event.result.is_ok(), "{:?}", event.result);
}

fn unique_id(byte: u8) -> UniqueId {
    UniqueId([byte; 16])
}

fn rates() -> BusBitRates {
    BusBitRates {
        nominal: BitRate::new(500_000),
        data: Some(BitRate::new(2_000_000)),
    }
}

#[test]
fn bus_node_args_reach_the_generated_handlers() {
    let mut node = Node::default();
    let called = node.called.clone();
    let mut args_buf = [0u8; 64];
    let mut request_buf = [0u8; 128];

    let args = SetNodeIdArgs {
        unique_id: unique_id(7),
        node: NodeId(UNib32(42)),
        origin: IdOrigin::Allocated,
    };
    let request = call(
        bus_node::SET_NODE_ID,
        args.to_ww_bytes(&mut args_buf).unwrap(),
        &mut request_buf,
    );
    run(
        |r, s, o| node.process_request_bytes(r, s, o, ()).unwrap().to_vec(),
        &request,
    );

    for item in [bus_node::SET_BIT_RATE, bus_node::KEEP_BIT_RATE] {
        let args = SetBitRateArgs {
            unique_id: unique_id(8),
            rates: rates(),
        };
        let request = call(
            item,
            args.to_ww_bytes(&mut args_buf).unwrap(),
            &mut request_buf,
        );
        run(
            |r, s, o| node.process_request_bytes(r, s, o, ()).unwrap().to_vec(),
            &request,
        );
    }

    let args = SwitchBitRateArgs { rates: rates() };
    let request = call(
        bus_node::SWITCH_BIT_RATE,
        args.to_ww_bytes(&mut args_buf).unwrap(),
        &mut request_buf,
    );
    run(
        |r, s, o| node.process_request_bytes(r, s, o, ()).unwrap().to_vec(),
        &request,
    );

    let args = SwitchStepArgs {
        t: UnixMicros::from_raw(1_700_000_000_000_000),
        step: SwitchStep::Keep,
    };
    let request = call(
        bus_node::SWITCH_STEP,
        args.to_ww_bytes(&mut args_buf).unwrap(),
        &mut request_buf,
    );
    run(
        |r, s, o| node.process_request_bytes(r, s, o, ()).unwrap().to_vec(),
        &request,
    );

    assert_eq!(
        *called.lock().unwrap(),
        vec![
            Called::SetNodeId(unique_id(7), NodeId(UNib32(42)), IdOrigin::Allocated),
            Called::SetBitRate(unique_id(8), rates()),
            Called::KeepBitRate(unique_id(8), rates()),
            Called::SwitchBitRate(rates()),
            Called::SwitchStep(1_700_000_000_000_000, SwitchStep::Keep),
        ]
    );
}

#[test]
fn allocator_args_reach_the_generated_handlers() {
    let mut allocator = Allocator::default();
    let called = allocator.called.clone();
    let mut args_buf = [0u8; 64];
    let mut request_buf = [0u8; 128];
    for preferred in [None, Some(NodeId(UNib32(5)))] {
        let args = AllocateArgs {
            unique_id: unique_id(9),
            preferred,
        };
        let request = call(
            allocator::ALLOCATE,
            args.to_ww_bytes(&mut args_buf).unwrap(),
            &mut request_buf,
        );
        run(
            |r, s, o| {
                allocator
                    .process_request_bytes(r, s, o, ())
                    .unwrap()
                    .to_vec()
            },
            &request,
        );
    }
    let args = IdConflictArgs {
        unique_id: unique_id(9),
        node: NodeId(UNib32(5)),
    };
    let request = call(
        allocator::ID_CONFLICT,
        args.to_ww_bytes(&mut args_buf).unwrap(),
        &mut request_buf,
    );
    run(
        |r, s, o| {
            allocator
                .process_request_bytes(r, s, o, ())
                .unwrap()
                .to_vec()
        },
        &request,
    );
    assert_eq!(
        *called.lock().unwrap(),
        vec![
            Called::Allocate(unique_id(9), None),
            Called::Allocate(unique_id(9), Some(NodeId(UNib32(5)))),
            Called::IdConflict(unique_id(9), NodeId(UNib32(5))),
        ]
    );
}
