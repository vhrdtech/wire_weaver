//! Nested levels and resource arrays through the local traits (CLT-58): [LocalPlant] implements [Plant] and hands
//! out its levels by reference, [server::Server] forwards every item of every level to it (`serve_trait`), and
//! [client::Client] implements the same traits on its level structs. A sink of a resource array and one in an
//! element of an array reach the trait with their indices (CLT-76).

use futures_lite::stream;
use serve_trait_gauge_api::{Gauge, Reading};
use serve_trait_levels_api::{Channel, ChannelIdx, Desk, Level, Plant, PlantError, Tag, Unit};
use std::sync::Mutex;
use tokio::sync::watch;
use wire_weaver::call::{
    CallError, Error, ErrorKind, ItemSource, ItemStream, item_stream, next_item,
};
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::{CallContext, Principal, ValidIndicesOwned};
use ww_keyed::KeyEvent;

use super::locked;

/// Units, slots and channels per unit.
pub const UNITS: u32 = 2;
pub const SLOTS: u32 = 3;
pub const CHANNELS: u8 = 2;
/// The highest limit a unit takes.
pub const LIMIT_MAX: Level = Level(50);

/// The tag of unit `index`.
pub fn unit_tag(index: u32) -> Tag {
    Tag(10 + index)
}

/// The key of channel `index`.
pub fn channel_key(index: u8) -> Level {
    Level(100 + u32::from(index))
}

/// The plant: its levels are fields, handed out as `&` references.
pub struct LocalPlant {
    pub desk: LocalDesk,
    units: Vec<LocalUnit>,
    gauge: LocalGauge,
    slots: Mutex<Vec<Level>>,
}

impl Default for LocalPlant {
    fn default() -> Self {
        LocalPlant {
            desk: LocalDesk {
                lamp: watch::Sender::new(Level(0)),
                pinged_for: Mutex::new(Vec::new()),
            },
            units: (0..UNITS)
                .map(|id| LocalUnit {
                    id,
                    level: watch::Sender::new(Level(0)),
                    limit: Mutex::new(LIMIT_MAX),
                    channels: (0..CHANNELS).map(LocalChannel).collect(),
                    logged: Mutex::default(),
                })
                .collect(),
            gauge: LocalGauge {
                zero: Mutex::new(Reading(0)),
            },
            slots: Mutex::new(vec![Level(0); SLOTS as usize]),
        }
    }
}

pub struct LocalDesk {
    lamp: watch::Sender<Level>,
    /// The principal each `ping` ran for (SRV-95).
    pub pinged_for: Mutex<Vec<Option<Principal>>>,
}

pub struct LocalUnit {
    id: u32,
    level: watch::Sender<Level>,
    limit: Mutex<Level>,
    channels: Vec<LocalChannel>,
    /// The bytes written to its `log` sink, each session ended with a `|`.
    logged: Mutex<Vec<u8>>,
}

pub struct LocalChannel(u8);

pub struct LocalGauge {
    zero: Mutex<Reading>,
}

impl LocalGauge {
    /// A gauge whose zero is `zero`.
    pub fn new(zero: Reading) -> Self {
        LocalGauge {
            zero: Mutex::new(zero),
        }
    }
}

impl LocalPlant {
    /// The bytes written to the `log` sink of unit `index`, each session ended with a `|`.
    pub fn logged(&self, index: usize) -> Vec<u8> {
        locked(&self.units[index].logged).clone()
    }
}

/// The value `values` holds now, then each new one, until its sender is gone.
// --8<-- [start:changes]
fn changes(values: watch::Receiver<Level>) -> ItemStream<Level> {
    item_stream(stream::unfold(
        (values, true),
        |(mut values, first)| async move {
            if !first {
                values.changed().await.ok()?;
            }
            let value = *values.borrow_and_update();
            Some((Ok(value), (values, false)))
        },
    ))
}
// --8<-- [end:changes]

/// `0..n` as valid indices.
fn first(n: u32) -> ValidIndicesOwned {
    ValidIndicesOwned::Range(UNib32(0)..UNib32(n))
}

/// The element at `index` of `elements`, `BadIndex` past the end.
fn element<T>(elements: &[T], index: usize) -> Result<&T, Error> {
    elements
        .get(index)
        .ok_or_else(|| Error::from_kind(ErrorKind::BadIndex))
}

impl Plant for LocalPlant {
    type Desk<'a> = &'a LocalDesk;

    fn desk(&self) -> &LocalDesk {
        &self.desk
    }

    type Unit<'a> = &'a LocalUnit;

    fn unit(&self, index: u32) -> Result<&LocalUnit, Error> {
        element(&self.units, index as usize)
    }

    type Gauge<'a> = &'a LocalGauge;

    fn gauge(&self) -> &LocalGauge {
        &self.gauge
    }

    async fn unit_valid_indices(&self, _cx: &CallContext) -> Result<ValidIndicesOwned, Error> {
        Ok(first(UNITS))
    }

    async fn unit_index_of(&self, _cx: &CallContext, key: Tag) -> Result<Option<u32>, Error> {
        Ok((0..UNITS).find(|&index| unit_tag(index) == key))
    }

    async fn unit_key(&self, _cx: &CallContext, index: u32) -> Result<Tag, Error> {
        element(&self.units, index as usize).map(|unit| unit_tag(unit.id))
    }

    async fn unit_keys(&self, _cx: &CallContext) -> Result<ItemStream<KeyEvent<u32, Tag>>, Error> {
        let added = (0..UNITS).map(|index| {
            Ok(KeyEvent::Added {
                index,
                key: unit_tag(index),
            })
        });
        Ok(item_stream(stream::iter(added)))
    }

    async fn read_slot(&self, _cx: &CallContext, index: u32) -> Result<Level, Error> {
        element(&locked(&self.slots), index as usize).copied()
    }

    async fn write_slot(&self, _cx: &CallContext, index: u32, slot: Level) -> Result<(), Error> {
        let mut slots = locked(&self.slots);
        let Some(s) = slots.get_mut(index as usize) else {
            return Err(ErrorKind::BadIndex.into());
        };
        *s = slot;
        Ok(())
    }

    async fn slot_valid_indices(&self, _cx: &CallContext) -> Result<ValidIndicesOwned, Error> {
        Ok(first(SLOTS))
    }

    async fn feed(&self, _cx: &CallContext, index: u32) -> Result<ItemStream<Level>, Error> {
        let level = element(&locked(&self.slots), index as usize)?.0;
        Ok(item_stream(stream::iter([
            Ok(Level(level)),
            Ok(Level(level * 2)),
        ])))
    }

    async fn feed_valid_indices(&self, _cx: &CallContext) -> Result<ValidIndicesOwned, Error> {
        Ok(first(SLOTS))
    }

    async fn intake(
        &self,
        _cx: &CallContext,
        index: u32,
        mut items: ItemSource<Level>,
    ) -> Result<(), Error> {
        while let Some(level) = next_item(&mut items).await {
            let mut slots = locked(&self.slots);
            let Some(slot) = slots.get_mut(index as usize) else {
                return Err(ErrorKind::BadIndex.into());
            };
            slot.0 += level.0;
        }
        Ok(())
    }

    async fn intake_valid_indices(&self, _cx: &CallContext) -> Result<ValidIndicesOwned, Error> {
        Ok(first(SLOTS))
    }
}

impl Desk for LocalDesk {
    async fn ping(&self, cx: &CallContext, n: Level) -> Result<Level, Error> {
        locked(&self.pinged_for).push(cx.principal);
        Ok(Level(n.0 + 1))
    }

    async fn read_lamp(&self, _cx: &CallContext) -> Result<Level, Error> {
        Ok(*self.lamp.borrow())
    }

    async fn write_lamp(&self, _cx: &CallContext, lamp: Level) -> Result<(), Error> {
        self.lamp.send_replace(lamp);
        Ok(())
    }

    // --8<-- [start:observe]
    async fn observe_lamp(&self, _cx: &CallContext) -> Result<ItemStream<Level>, Error> {
        Ok(changes(self.lamp.subscribe()))
    }
    // --8<-- [end:observe]
}

impl Unit for LocalUnit {
    type Channel<'a> = &'a LocalChannel;

    fn channel(&self, index: ChannelIdx) -> Result<&LocalChannel, Error> {
        element(&self.channels, usize::from(index.0))
    }

    async fn channel_valid_indices(&self, _cx: &CallContext) -> Result<ValidIndicesOwned, Error> {
        Ok(first(u32::from(CHANNELS)))
    }

    async fn channel_index_of(
        &self,
        _cx: &CallContext,
        key: Level,
    ) -> Result<Option<ChannelIdx>, Error> {
        Ok((0..CHANNELS)
            .find(|&index| channel_key(index) == key)
            .map(ChannelIdx))
    }

    async fn channel_key(&self, _cx: &CallContext, index: ChannelIdx) -> Result<Level, Error> {
        element(&self.channels, usize::from(index.0)).map(|channel| channel_key(channel.0))
    }

    async fn channel_keys(
        &self,
        _cx: &CallContext,
    ) -> Result<ItemStream<KeyEvent<ChannelIdx, Level>>, Error> {
        // the last channel only: its element is gone again
        let last = CHANNELS - 1;
        Ok(item_stream(stream::iter([
            Ok(KeyEvent::Added {
                index: ChannelIdx(last),
                key: channel_key(last),
            }),
            Ok(KeyEvent::Removed {
                index: ChannelIdx(last),
            }),
        ])))
    }

    async fn id(&self, _cx: &CallContext) -> Result<Level, Error> {
        Ok(Level(self.id))
    }

    async fn log(
        &self,
        _cx: &CallContext,
        mut items: ItemSource<TailBytesOwned>,
    ) -> Result<(), Error> {
        while let Some(bytes) = next_item(&mut items).await {
            locked(&self.logged).extend_from_slice(&bytes.0);
        }
        locked(&self.logged).push(b'|');
        Ok(())
    }

    async fn read_level(&self, _cx: &CallContext) -> Result<Level, Error> {
        Ok(*self.level.borrow())
    }

    async fn write_level(&self, _cx: &CallContext, level: Level) -> Result<(), Error> {
        self.level.send_replace(level);
        Ok(())
    }

    async fn read_limit(&self, _cx: &CallContext) -> Result<Level, Error> {
        Ok(*locked(&self.limit))
    }

    async fn write_limit(
        &self,
        _cx: &CallContext,
        limit: Level,
    ) -> Result<(), CallError<PlantError>> {
        if limit.0 > LIMIT_MAX.0 {
            return Err(CallError::Api(PlantError::OverLimit { max: LIMIT_MAX }));
        }
        *locked(&self.limit) = limit;
        Ok(())
    }

    async fn observe_level(&self, _cx: &CallContext) -> Result<ItemStream<Level>, Error> {
        Ok(changes(self.level.subscribe()))
    }

    async fn ticks(
        &self,
        _cx: &CallContext,
        count: Level,
    ) -> Result<Result<(Level, ItemStream<Level>), PlantError>, Error> {
        if count.0 == 0 {
            return Ok(Err(PlantError::Refused));
        }
        let from = self.id;
        let items = stream::iter((from..from + count.0).map(|n| Ok(Level(n))));
        Ok(Ok((count, item_stream(items))))
    }

    async fn steps(
        &self,
        _cx: &CallContext,
        count: Level,
    ) -> Result<(Level, ItemStream<Level>), Error> {
        let from = self.id;
        let items = stream::iter((from..from + count.0).map(|n| Ok(Level(n))));
        Ok((Level(from), item_stream(items)))
    }
}

impl Channel for LocalChannel {
    async fn gain(&self, _cx: &CallContext, by: Level) -> Result<Level, CallError<PlantError>> {
        if by.0 == 0 {
            return Err(CallError::Api(PlantError::Refused));
        }
        Ok(Level(by.0 * (u32::from(self.0) + 1)))
    }
}

impl Gauge for LocalGauge {
    async fn reading(&self, _cx: &CallContext) -> Result<Reading, Error> {
        Ok(Reading(100 - locked(&self.zero).0))
    }

    async fn read_zero(&self, _cx: &CallContext) -> Result<Reading, Error> {
        Ok(*locked(&self.zero))
    }

    async fn write_zero(&self, _cx: &CallContext, zero: Reading) -> Result<(), Error> {
        *locked(&self.zero) = zero;
        Ok(())
    }

    async fn readings(&self, _cx: &CallContext) -> Result<ItemStream<Reading>, Error> {
        Ok(item_stream(stream::iter((0..3).map(|n| Ok(Reading(n))))))
    }
}

/// The server: every handler of every level generated, forwarding to the shared [LocalPlant].
pub mod server {
    use super::LocalPlant;
    use std::sync::Arc;
    use wire_weaver::{EventWriter, MessageSink};
    use wire_weaver_server::{Backend, Connection, Pumps, Serves, ServesSinks};
    use ww_device::Instant;
    use ww_stream::observe::ObserveLimits;

    /// The longest message, the in-process listener's.
    pub const MESSAGE_LEN: usize = 4096;

    /// One connection's server.
    pub struct Server {
        plant: Arc<LocalPlant>,
        pumps: Pumps,
        /// What the host observes, the watches of `observe_<name>` feeding it (CLT-58)
        observe: api_impl::ObserveState,
        update_buf: Vec<u8>,
    }

    impl Server {
        /// The server of `connection`, forwarding to `plant`.
        pub fn new(plant: Arc<LocalPlant>, connection: &Connection) -> Self {
            Server {
                plant,
                pumps: connection.pumps.clone(),
                observe: api_impl::ObserveState::new(ObserveLimits::DEFAULT),
                update_buf: vec![0; MESSAGE_LEN],
            }
        }

        fn observe_state(&mut self) -> &mut api_impl::ObserveState {
            &mut self.observe
        }
    }

    impl Serves for Server {
        type Service = LocalPlant;
        type Pumps = Pumps;

        fn service(&self) -> &LocalPlant {
            &self.plant
        }

        fn pumps(&self) -> &Pumps {
            &self.pumps
        }
    }

    impl ServesSinks for Server {
        type Handle = Arc<LocalPlant>;

        fn service_handle(&self) -> Arc<LocalPlant> {
            self.plant.clone()
        }
    }

    // --8<-- [start:backend]
    impl Backend for Server {
        /// A watch had a change.
        fn wait(&mut self) -> impl Future<Output = ()> {
            self.pumps.changed()
        }

        fn next_wake(&mut self, now: Instant) -> Option<Instant> {
            self.observe_next_wake(now.as_micros())
                .map(Instant::from_micros)
        }

        async fn poll(
            &mut self,
            out: &mut EventWriter<'_, impl MessageSink>,
            medium: (),
            now: Instant,
        ) {
            let mut buf = std::mem::take(&mut self.update_buf);
            let _ = self
                .poll_properties(out, medium, now.as_micros(), &mut buf)
                .await;
            self.update_buf = buf;
        }
    }
    // --8<-- [end:backend]

    /// What a client checks in link setup.
    pub fn link_config() -> ww_device::LinkConfig<'static> {
        ww_device::LinkConfig::new(
            serve_trait_levels_api::PLANT_API_FULL_GID,
            serve_trait_levels_api::PLANT_API_WIRE_VERSION,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        )
    }

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            serve_trait_levels_api :: PlantApi for super::Server,
            server = true,
            serve_trait = "serve_trait_levels_api::Plant",
        );
    }
}

/// The generated client, implementing [Plant] and, on its level structs, the levels' traits.
pub mod client {
    use wire_weaver_client::{ClientConfig, Commander, WwClient};

    pub struct Client {
        pub cmd: Commander,
    }

    impl WwClient for Client {
        fn default_config() -> ClientConfig {
            ClientConfig::default()
        }

        fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
            Ok(Self { cmd })
        }
    }

    mod api_client {
        wire_weaver::ww_codegen!(
            serve_trait_levels_api :: PlantApi for super::Client,
            client = "std_client",
            impl_local_trait = "serve_trait_levels_api::Plant",
        );
    }
}

/// The traits of the API and its levels without `Send` (SRV-73), made here: `Plant`, `Desk`, `Unit` and `Channel`
/// with `LocalBoxFuture`s, `Rc` trait objects and `LocalItemStream`s; the gauge's level stays its crate's.
pub mod not_send {
    wire_weaver::ww_codegen!(
        serve_trait_levels_api::PlantApi,
        local_trait = "Plant",
        local_trait_send = false,
    );
}
