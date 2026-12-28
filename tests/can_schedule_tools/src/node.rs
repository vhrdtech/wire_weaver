//! Nodes on the simulated bus: a server that takes part in discovery and serves one of the two APIs.

use std::time::Duration;

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UNib32;
use ww_can_sim::{Bus, Crystal, Driver, NodeConfig as SimConfig};
use ww_chorus::discovery::{IdPolicy, KeptId, NodeConfig, NodeDiscovery};
use ww_chorus::ww_chorus_api::{NodeId, UniqueId};
use ww_chorus::{Node, Table};
use ww_chorus_api::{Cause, ScheduleHash, Sending, SlotReport, units};
use ww_client_server::held::SharedTime;
use ww_device::can::{CanSink, CanSource};
use ww_device::transport::RxFramer;
use ww_device::{FramedRx, FramedTx, LinkConfig, Server};
use ww_link::CanFraming;
use ww_link::can::{AnonymousId, CanSender};
use ww_si::{Fixed, Index, Micros, Millis};
use ww_version::{Version, WireVersion};

const MESSAGE: usize = 256;

/// The node serves no role of a bus API.
static TABLE: Table = Table {
    roles: &[],
    groups: &[],
    sync_points: &[],
};

type Rx<'a> =
    FramedRx<'a, CanSource<Driver, 64, 3>, ww_tap::NoTap, RxFramer<'a, CanFraming, CanSender, 3>>;

/// What a node with `SlotSchedule` tells.
pub struct Scheduled {
    pub hash: u64,
    pub sending: Sending,
    pub slots: Vec<SlotReport>,
}

/// A report of one slot, with `count` in the first counter, one more in the next, and so on.
pub fn report(slot: u16, start: u32, count: u32) -> SlotReport {
    let frames = |n: u32| Fixed::new(UNib32(count + n));
    SlotReport {
        slot: Index::<units::ScheduleSlot, u16>::new(slot),
        start: Micros::new(UNib32(start)),
        sent: frames(0),
        late: frames(1),
        empty: frames(2),
        skipped: frames(3),
        not_sent: frames(4),
        delayed: frames(5),
    }
}

// --8<-- [start:handlers]
impl Scheduled {
    async fn get_schedule_hash(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<ScheduleHash, CommonError<'_>> {
        Value(ScheduleHash(self.hash))
    }

    async fn get_schedule_sending(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Sending, CommonError<'_>> {
        Value(self.sending)
    }

    fn valid_indices_root_schedule_slots(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..self.slots.len() as u32)
    }

    async fn get_schedule_slots(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
    ) -> GetResult<SlotReport, CommonError<'_>> {
        // a client asks only for the valid indices
        let slot = self.slots.get(index_chain[0].get().0 as usize).copied();
        Value(slot.unwrap_or_else(|| report(0, 0, 0)))
    }
}
// --8<-- [end:handlers]

/// A node without the trait.
pub struct Plain;

impl Plain {
    async fn get_running(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        Value(true)
    }
}

mod scheduled_api {
    wire_weaver::ww_codegen!(
        can_schedule_tools_api :: ScheduledNode for super::Scheduled,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
    );
}

mod plain_api {
    wire_weaver::ww_codegen!(
        can_schedule_tools_api :: PlainNode for super::Plain,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
    );
}

/// Gives `$server` to the link: its requests go to the generated code.
macro_rules! backend {
    ($server:ty, $gid:ident) => {
        impl wire_weaver::WireWeaverAsyncApiBackend for $server {
            type Medium = ();
            type Lock = wire_weaver::CriticalSectionRawMutex;

            async fn process_bytes<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                out: &mut EventQueue<'_, Self::Lock>,
                medium: (),
                data: &[u8],
                scratch: &'a mut [u8],
            ) -> Result<&'a [u8], ShrinkWrapError> {
                self.process_request_from(origin, data, scratch, out, medium)
                    .await
            }

            fn version(&self) -> wire_weaver::ww_version::FullVersion<'_> {
                can_schedule_tools_api::$gid
            }
        }
    };
}

backend!(Scheduled, SCHEDULED_NODE_FULL_GID);
backend!(Plain, PLAIN_NODE_FULL_GID);

/// Serves node `$id` on `$bus` with the API `$api` for ever.
macro_rules! serve {
    ($bus:expr, $id:expr, $api:ident, $gid:ident, $wire:ident, $backend:expr) => {{
        let bus: Bus = $bus;
        let id: u8 = $id;
        let sim = bus.attach(SimConfig {
            rx_fifo_len: 31,
            ..SimConfig::default()
        });
        let crystal = Crystal::new(&bus, Duration::ZERO, 0);
        let driver = || Driver::new(sim.clone()).with_crystal(crystal.clone());
        let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE + 8]);
        let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
        let api_hash = $api::api_hash();
        let about = NodeConfig {
            unique_id: UniqueId([id; 16]),
            api_hash: api_hash.no_docs.hash.as_slice(),
            bus_wire: WireVersion::new(1, 0),
            firmware: Version::new(1, 2, 3),
            groups: &[],
            serial: None,
            max_node_id: NodeId(UNib32(63)),
            id_policy: IdPolicy::ByOrigin,
            heartbeat_period: Millis::new(1000),
            can_run_at: |_| true,
        };
        let kept = KeptId::allocated(NodeId(UNib32(id.into())));
        let mut discovery = NodeDiscovery::new(about, Some(kept), None, id.into());
        let mut node = Node::<8, 4, 64, 2>::new(&TABLE);
        let pseudo = AnonymousId::from_bits(id.into());
        let sink = CanSink::<_, CanFraming>::anonymous(driver(), pseudo);
        let source = CanSource::<_, 64, 3, CanFraming>::unaddressed(driver()).with_groups();
        let rx: Rx<'_> = FramedRx::with_slots(source, &mut assembly, MESSAGE);
        let config = LinkConfig::new(
            can_schedule_tools_api::$gid,
            can_schedule_tools_api::$wire,
            $api::api_hash(),
            $api::image_facts(),
            ww_client_server::COMPACT_VERSION,
        );
        let mut server = Server::new(
            config,
            FramedTx::new(sink, &mut frame),
            rx,
            crystal.clone(),
            &mut scratch,
            &mut event_scratch,
        )
        .with_sessions::<1>()
        .with_chorus(&mut node, || SharedTime::Free)
        .with_discovery(&mut discovery);
        let mut backend = $backend;
        loop {
            let ready = server.wait().await;
            server.handle(ready, &mut backend).await;
            while server.bus_mut().take_event().is_some() {}
        }
    }};
}

pub async fn serve_scheduled(bus: Bus, id: u8, backend: Scheduled) {
    use scheduled_api as api;
    serve!(
        bus,
        id,
        api,
        SCHEDULED_NODE_FULL_GID,
        SCHEDULED_NODE_WIRE_VERSION,
        backend
    )
}

pub async fn serve_plain(bus: Bus, id: u8) {
    use plain_api as api;
    serve!(
        bus,
        id,
        api,
        PLAIN_NODE_FULL_GID,
        PLAIN_NODE_WIRE_VERSION,
        Plain
    )
}

/// The sending state of a node whose clock does not have the time of the bus.
pub const NO_CLOCK: Sending = Sending::Ordinary(Cause::NoClock);
