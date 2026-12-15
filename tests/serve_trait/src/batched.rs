//! Batched streams through the local traits (CLT-89): [LocalBatched] implements [Batched], a plain implementation
//! keeping every item so that a resume replays them, [server::Server] forwards to it (`serve_trait`) and packs its
//! items into batches, [client::Client] implements [Batched] too.

use futures_lite::{Stream, StreamExt, stream};
use std::sync::{Arc, Mutex};
use streams_batched_api::{Batched, Frame, Sample, SampleError};
use tokio::sync::watch;
use wire_weaver::CallContext;
use wire_weaver::call::{Error, ItemStream, item_stream};
use wire_weaver::stream::{Cause, Cursor, Positioned, Run, Session, Timed};
use wire_weaver::ww_api::ww_error::{CommonErrorOwned, DetailOwned};
use ww_si::origins::{DeviceMicros, DeviceMillis};

use super::locked;

/// The session of the counted streams: one for the implementation's whole life, it keeps every item.
pub const SESSION: u32 = 3;

/// Items in order, the position of each its index; a lost one is `None`.
struct Log<T> {
    items: Mutex<Vec<Option<T>>>,
    /// How many items there are, for the streams waiting for the next one.
    count: watch::Sender<u64>,
}

impl<T: Clone + Send + 'static> Log<T> {
    fn new() -> Arc<Self> {
        Arc::new(Log {
            items: Mutex::default(),
            count: watch::Sender::new(0),
        })
    }

    fn push(&self, item: Option<T>) {
        let mut items = locked(&self.items);
        items.push(item);
        self.count.send_replace(items.len() as u64);
    }

    fn len(&self) -> u64 {
        locked(&self.items).len() as u64
    }

    /// The items from position `from` on with their positions, `None` where one was lost: the kept ones, then each
    /// new one.
    fn from(self: &Arc<Self>, from: u64) -> impl Stream<Item = (u64, Option<T>)> + Send + 'static {
        let state = (self.clone(), self.count.subscribe(), from);
        stream::unfold(state, |(log, mut count, pos)| async move {
            loop {
                let item = locked(&log.items).get(pos as usize).cloned();
                if let Some(item) = item {
                    return Some(((pos, item), (log, count, pos + 1)));
                }
                count.changed().await.ok()?;
            }
        })
    }

    /// The items of `session` as `Positioned` ones, each made by `item` from its run, position and kept item: the
    /// session, the kept ones from where it resumes as backfill, then each new one; a lost one is a gap.
    fn positioned<U: Send + 'static, Tf: Send + 'static>(
        self: &Arc<Self>,
        session: Session,
        item: impl Fn(Run, u64, T) -> Positioned<U, Tf> + Send + Sync + 'static,
    ) -> ItemStream<Positioned<U, Tf>> {
        let live_from = session.live_from;
        let start = session.resume_from.unwrap_or(live_from);
        let item = Arc::new(item);
        let to_item = move |run: Run| {
            let item = item.clone();
            move |(pos, value)| {
                Ok(match value {
                    Some(value) => item(run, pos, value),
                    None => Positioned::Gap {
                        run,
                        at: pos,
                        units: 1,
                        cause: Cause::Device,
                    },
                })
            }
        };
        let backfill = (start < live_from).then(|| {
            let kept = self.from(start).take((live_from - start) as usize);
            kept.map(to_item(Run::Backfill))
                .chain(stream::once(Ok(Positioned::BackfillDone)))
        });
        let live = self.from(live_from).map(to_item(Run::Live));
        let items = stream::iter(backfill).flatten().chain(live);
        item_stream(stream::once(Ok(Positioned::Session(session))).chain(items))
    }

    /// A session resuming from `cursor`: the items from there are kept when it names `session_of` the stream.
    fn resumed(&self, cursor: Cursor, session: u32) -> Result<Session, Error> {
        let live_from = self.len();
        if cursor.session != session || cursor.pos > live_from {
            return Err(Error::common(CommonErrorOwned::WrongState {
                reason: DetailOwned::text("no such session"),
            }));
        }
        Ok(Session {
            session,
            oldest: 0,
            live_from,
            resume_from: Some(cursor.pos),
            ended: None,
        })
    }
}

/// A sample with its full time.
type TimedSample = (DeviceMicros<u64>, Sample);

/// The items of the batched streams: samples of the timed ones, frames, slow samples in ms.
pub struct LocalBatched {
    samples: Arc<Log<TimedSample>>,
    frames: Arc<Log<Frame>>,
    slow: Arc<Log<(DeviceMillis<u64>, Sample)>>,
}

impl Default for LocalBatched {
    fn default() -> Self {
        LocalBatched {
            samples: Log::new(),
            frames: Log::new(),
            slow: Log::new(),
        }
    }
}

impl LocalBatched {
    /// A sample of `value` at `t` into `plain`, `counted` and `reliable`.
    pub fn push_sample(&self, t: DeviceMicros<u64>, value: i32) {
        self.samples.push(Some((t, Sample { value })));
    }

    /// A sample lost: a gap of one unit in `counted` and `reliable`, nothing in `plain`.
    pub fn lose_sample(&self) {
        self.samples.push(None);
    }

    /// A frame into `frames`.
    pub fn push_frame(&self, frame: Frame) {
        self.frames.push(Some(frame));
    }

    /// A sample of `value` at `t` into `slow`.
    pub fn push_slow(&self, t: DeviceMillis<u64>, value: i32) {
        self.slow.push(Some((t, Sample { value })));
    }

    /// The samples of `session` of a reliable stream with `gain`, their values times it.
    fn gained(
        &self,
        session: Session,
        gain: i32,
    ) -> ItemStream<Positioned<Sample, DeviceMicros<u64>>> {
        self.samples
            .positioned(session, move |run, pos, (t, sample)| {
                timed_item(
                    run,
                    pos,
                    t,
                    Sample {
                        value: sample.value * gain,
                    },
                )
            })
    }
}

/// An item of one unit at `pos`, made at `t`.
fn timed_item<T>(
    run: Run,
    pos: u64,
    t: DeviceMicros<u64>,
    value: T,
) -> Positioned<T, DeviceMicros<u64>> {
    Positioned::Item {
        pos,
        units: 1,
        t: Some(t),
        clock_epoch: None,
        run,
        value,
    }
}

/// An item of one unit at `pos`, without a time.
fn untimed_item<T>(run: Run, pos: u64, value: T) -> Positioned<T> {
    Positioned::Item {
        pos,
        units: 1,
        t: None,
        clock_epoch: None,
        run,
        value,
    }
}

/// The session number of a reliable stream with `gain`: a resume carries no arguments, its cursor names the gain.
fn gain_session(gain: i32) -> u32 {
    gain.unsigned_abs() + SESSION
}

impl Batched for LocalBatched {
    async fn plain(
        &self,
        _cx: &CallContext,
    ) -> Result<ItemStream<Timed<Sample, DeviceMicros<u64>>>, Error> {
        let items = self.samples.from(self.samples.len());
        Ok(item_stream(items.filter_map(|(_, item)| {
            item.map(|(t, sample)| Ok(Timed::new(t, sample)))
        })))
    }

    async fn counted(
        &self,
        _cx: &CallContext,
    ) -> Result<ItemStream<Positioned<Sample, DeviceMicros<u64>>>, Error> {
        let session = Session::new(SESSION, self.samples.len());
        Ok(self.gained(session, 1))
    }

    async fn counted_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Sample, DeviceMicros<u64>>>, Error> {
        let session = self.samples.resumed(cursor, SESSION)?;
        Ok(self.gained(session, 1))
    }

    async fn reliable(
        &self,
        _cx: &CallContext,
        gain: i32,
    ) -> Result<Result<((), ItemStream<Positioned<Sample, DeviceMicros<u64>>>), SampleError>, Error>
    {
        if gain <= 0 {
            return Ok(Err(SampleError::ZeroGain));
        }
        let session = Session::new(gain_session(gain), self.samples.len());
        Ok(Ok(((), self.gained(session, gain))))
    }

    async fn reliable_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Sample, DeviceMicros<u64>>>, Error> {
        let gain = i32::try_from(cursor.session.saturating_sub(SESSION)).unwrap_or(0);
        let session = self.samples.resumed(cursor, gain_session(gain))?;
        Ok(self.gained(session, gain))
    }

    async fn frames(&self, _cx: &CallContext) -> Result<ItemStream<Positioned<Frame>>, Error> {
        let session = Session::new(SESSION, self.frames.len());
        Ok(self.frames.positioned(session, untimed_item))
    }

    async fn frames_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Frame>>, Error> {
        let session = self.frames.resumed(cursor, SESSION)?;
        Ok(self.frames.positioned(session, untimed_item))
    }

    async fn slow(
        &self,
        _cx: &CallContext,
    ) -> Result<ItemStream<Timed<Sample, DeviceMillis<u64>>>, Error> {
        let items = self.slow.from(self.slow.len());
        Ok(item_stream(items.filter_map(|(_, item)| {
            item.map(|(t, sample)| Ok(Timed::new(t, sample)))
        })))
    }

    async fn produce_slow(
        &self,
        _cx: &CallContext,
        count: u32,
        t0: DeviceMillis<u16>,
    ) -> Result<(), Error> {
        for i in 0..count {
            let t = DeviceMillis::from_raw(u64::from(t0.raw()) + u64::from(i));
            self.push_slow(t, i32::try_from(i).unwrap_or(i32::MAX));
        }
        Ok(())
    }

    async fn produce(&self, _cx: &CallContext, count: u32, t0_us: u32) -> Result<(), Error> {
        for i in 0..count {
            let t = DeviceMicros::from_raw(u64::from(t0_us) + 40 * u64::from(i));
            self.push_sample(t, i32::try_from(i).unwrap_or(i32::MAX));
            self.push_frame(Frame {
                number: i,
                ok: true,
            });
        }
        Ok(())
    }

    async fn flush(&self, _cx: &CallContext) -> Result<(), Error> {
        // the served batches are sealed by their age and size
        Ok(())
    }
}

/// The server: every handler generated, forwarding to the shared [LocalBatched], its batches sealed as `limits`
/// say.
pub mod server {
    use super::LocalBatched;
    use std::sync::Arc;
    use wire_weaver_server::batch::BatchLimits;
    use wire_weaver_server::{Backend, Connection, Pumps, Serves};

    /// The longest message, the in-process listener's.
    pub const MESSAGE_LEN: usize = 4096;

    /// One connection's server.
    pub struct Server {
        batched: Arc<LocalBatched>,
        pumps: Pumps,
        limits: BatchLimits,
    }

    impl Server {
        /// The server of `connection`, forwarding to `batched`, sealing batches as `limits` say.
        pub fn new(
            batched: Arc<LocalBatched>,
            connection: &Connection,
            limits: BatchLimits,
        ) -> Self {
            Server {
                batched,
                pumps: connection.pumps.clone(),
                limits,
            }
        }
    }

    // --8<-- [start:batch_limits]
    impl Serves for Server {
        type Service = LocalBatched;
        type Pumps = Pumps;

        fn service(&self) -> &LocalBatched {
            &self.batched
        }

        fn pumps(&self) -> &Pumps {
            &self.pumps
        }

        fn batch_limits(&self) -> BatchLimits {
            self.limits
        }
    }
    // --8<-- [end:batch_limits]

    impl Backend for Server {}

    /// What a client checks in link setup.
    pub fn link_config() -> ww_device::LinkConfig<'static> {
        ww_device::LinkConfig::new(
            streams_batched_api::STREAMS_BATCHED_FULL_GID,
            streams_batched_api::STREAMS_BATCHED_WIRE_VERSION,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        )
    }

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            streams_batched_api :: StreamsBatched for super::Server,
            server = true,
            serve_trait = "streams_batched_api::Batched",
        );
    }
}

/// The generated client, implementing [Batched].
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
            streams_batched_api :: StreamsBatched for super::Client,
            client = "std_client",
            impl_local_trait = "streams_batched_api::Batched",
        );
    }
}
