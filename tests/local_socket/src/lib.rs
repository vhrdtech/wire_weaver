//! A program served on a local socket: [Bench] implements the local trait [Scope], [server] serves it to other
//! programs, [client] is the generated client implementing [Scope] over the socket (CLT-57).

use futures_lite::stream::{self, StreamExt};
use local_socket_api::{Channel, Edge, NoteOwned, Sample, Scope, ScopeError, Shot, Trigger};
use std::sync::{Mutex, MutexGuard};
use tokio::sync::watch;
use wire_weaver::call::{
    CallError, Error, ErrorKind, ItemSource, ItemStream, item_stream, next_item,
};
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::stream::{Cursor, Positioned, Run, Session};
use wire_weaver::ww_api::ww_error::{CommonErrorOwned, DetailOwned};
use wire_weaver::{CallContext, ValidIndicesOwned};
use ww_si::origins::{Celsius, DeviceMicros};
use ww_si::prefix::{Micro, Milli, One};
use ww_si::units::{Item, Kelvin, Second, Volt};
use ww_si::{Fixed, Point, Range};

type Millivolts = Fixed<Volt, Milli, i32>;
type Count = Fixed<Item, One, u32>;

/// The highest level the scope measures.
pub const LEVEL_MAX: Millivolts = Fixed::new(5000);

/// Shots and samples of the streams that never end.
pub const SHOTS: u32 = 3;

/// The session of every positioned stream: the same items each time.
const SESSION: u32 = 1;

/// How many inputs and channels there are.
const INPUTS: u32 = 2;

/// The type of the `ambient` property.
pub type Ambient = Point<Celsius, Fixed<Kelvin, One, i16>>;

/// The scope's state.
pub struct Bench {
    hanging: watch::Sender<u32>,
    timebase: Mutex<Fixed<Second, Micro, u32, Range<1, 1000000>>>,
    ambient: Mutex<Ambient>,
    level: watch::Sender<Millivolts>,
    inputs: Mutex<Vec<Millivolts>>,
    log: Mutex<Vec<NoteOwned>>,
    trigger: BenchTrigger,
    channels: Vec<BenchChannel>,
}

pub struct BenchTrigger(watch::Sender<Edge>);

pub struct BenchChannel {
    number: u32,
    scale: Mutex<Fixed<Volt, Milli, u16>>,
}

impl Default for Bench {
    fn default() -> Self {
        Bench {
            hanging: watch::Sender::new(0),
            timebase: Mutex::new(Fixed::try_new(100).expect("in range")),
            ambient: Mutex::new(Ambient::from_raw(20)),
            level: watch::Sender::new(Millivolts::new(0)),
            inputs: Mutex::new(vec![Millivolts::new(0); INPUTS as usize]),
            log: Mutex::default(),
            trigger: BenchTrigger(watch::Sender::new(Edge::Rising)),
            channels: (0..INPUTS)
                .map(|number| BenchChannel {
                    number,
                    scale: Mutex::new(Fixed::new(500)),
                })
                .collect(),
        }
    }
}

/// Takes `m`; a poisoned lock panics, as the thread that poisoned it did.
fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock()
        .expect("lock poisoned: a thread panicked while holding it")
}

/// The value `values` holds now, then each new one, until its sender is gone.
fn changes<T: Clone + Send + Sync + 'static>(values: watch::Receiver<T>) -> ItemStream<T> {
    item_stream(stream::unfold(
        (values, true),
        |(mut values, first)| async move {
            if !first {
                values.changed().await.ok()?;
            }
            let value = values.borrow_and_update().clone();
            Some((Ok(value), (values, false)))
        },
    ))
}

/// Items `0..count` of `value` at positions from where `session` starts.
fn positioned<T: Send + 'static, Tf: Send + 'static>(
    session: Session,
    count: u32,
    item: impl Fn(u32) -> (Option<Tf>, T) + Send + 'static,
) -> impl stream::Stream<Item = Result<Positioned<T, Tf>, Error>> + Send + 'static {
    let from = session.resume_from.unwrap_or(session.live_from);
    let from = u32::try_from(from).unwrap_or(count);
    let items = (from..count).map(move |n| {
        let (t, value) = item(n);
        Ok(Positioned::Item {
            pos: u64::from(n),
            units: 1,
            t,
            clock_epoch: None,
            run: Run::Live,
            value,
        })
    });
    stream::once(Ok(Positioned::Session(session))).chain(stream::iter(items))
}

/// The session continuing at `cursor`, everything from there still to come.
fn resumed(cursor: Cursor) -> Result<Session, Error> {
    if cursor.session != SESSION {
        return Err(Error::common(CommonErrorOwned::WrongState {
            reason: DetailOwned::text("no such session"),
        }));
    }
    Ok(Session {
        session: SESSION,
        oldest: 0,
        live_from: cursor.pos,
        resume_from: Some(cursor.pos),
        ended: None,
    })
}

fn sample(n: u32) -> (Option<DeviceMicros<u64>>, Sample) {
    let level = Millivolts::new(i32::try_from(n).unwrap_or(i32::MAX));
    let t = DeviceMicros::from_raw(u64::from(n) * 10);
    (Some(t), Sample { level })
}

/// `0..INPUTS`.
fn inputs() -> ValidIndicesOwned {
    ValidIndicesOwned::Range(UNib32(0)..UNib32(INPUTS))
}

fn bad_index() -> Error {
    Error::from_kind(ErrorKind::BadIndex)
}

/// One more waiting call while it lives, also when the server drops it.
struct Hanging<'a>(&'a watch::Sender<u32>);

impl Drop for Hanging<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}

impl Scope for Bench {
    type Trigger<'a> = &'a BenchTrigger;

    fn trigger(&self) -> &BenchTrigger {
        &self.trigger
    }

    type Channel<'a> = &'a BenchChannel;

    fn channel(&self, index: u32) -> Result<&BenchChannel, Error> {
        self.channels.get(index as usize).ok_or_else(bad_index)
    }

    async fn channel_valid_indices(&self, _cx: &CallContext) -> Result<ValidIndicesOwned, Error> {
        Ok(inputs())
    }

    async fn amplify(
        &self,
        _cx: &CallContext,
        input: Millivolts,
        gain: i8,
    ) -> Result<Millivolts, Error> {
        Ok(Millivolts::new(input.get() * i32::from(gain)))
    }

    async fn arm(
        &self,
        _cx: &CallContext,
        level: Millivolts,
    ) -> Result<Shot, CallError<ScopeError>> {
        if level.get() > LEVEL_MAX.get() {
            return Err(CallError::Api(ScopeError::OverRange { max: LEVEL_MAX }));
        }
        Ok(Shot(1))
    }

    async fn hang(&self, _cx: &CallContext) -> Result<(), Error> {
        self.hanging.send_modify(|n| *n += 1);
        let _hanging = Hanging(&self.hanging);
        std::future::pending().await
    }

    async fn read_hanging(&self, _cx: &CallContext) -> Result<Count, Error> {
        Ok(Count::new(*self.hanging.borrow()))
    }

    async fn read_ambient(&self, _cx: &CallContext) -> Result<Ambient, Error> {
        Ok(*locked(&self.ambient))
    }

    async fn write_ambient(&self, _cx: &CallContext, ambient: Ambient) -> Result<(), Error> {
        *locked(&self.ambient) = ambient;
        Ok(())
    }

    async fn read_timebase(
        &self,
        _cx: &CallContext,
    ) -> Result<Fixed<Second, Micro, u32, Range<1, 1000000>>, Error> {
        Ok(*locked(&self.timebase))
    }

    async fn write_timebase(
        &self,
        _cx: &CallContext,
        timebase: Fixed<Second, Micro, u32, Range<1, 1000000>>,
    ) -> Result<(), Error> {
        *locked(&self.timebase) = timebase;
        Ok(())
    }

    async fn read_level(&self, _cx: &CallContext) -> Result<Millivolts, Error> {
        Ok(*self.level.borrow())
    }

    async fn write_level(&self, _cx: &CallContext, level: Millivolts) -> Result<(), Error> {
        self.level.send_replace(level);
        Ok(())
    }

    async fn observe_level(&self, _cx: &CallContext) -> Result<ItemStream<Millivolts>, Error> {
        Ok(changes(self.level.subscribe()))
    }

    async fn read_input(&self, _cx: &CallContext, index: u32) -> Result<Millivolts, Error> {
        locked(&self.inputs)
            .get(index as usize)
            .copied()
            .ok_or_else(bad_index)
    }

    async fn write_input(
        &self,
        _cx: &CallContext,
        index: u32,
        input: Millivolts,
    ) -> Result<(), Error> {
        *locked(&self.inputs)
            .get_mut(index as usize)
            .ok_or_else(bad_index)? = input;
        Ok(())
    }

    async fn input_valid_indices(&self, _cx: &CallContext) -> Result<ValidIndicesOwned, Error> {
        Ok(inputs())
    }

    async fn shots(&self, _cx: &CallContext) -> Result<ItemStream<Shot>, Error> {
        let shots = stream::iter((0..SHOTS).map(|n| Ok(Shot(n))));
        Ok(item_stream(shots.chain(stream::pending())))
    }

    async fn burst(
        &self,
        _cx: &CallContext,
        count: Count,
    ) -> Result<Result<(Shot, ItemStream<Shot>), ScopeError>, Error> {
        let count = count.get();
        if count == 0 {
            return Ok(Err(ScopeError::Nothing));
        }
        let shots = stream::iter((0..count).map(|n| Ok(Shot(n))));
        Ok(Ok((Shot(count), item_stream(shots))))
    }

    async fn sweep(
        &self,
        _cx: &CallContext,
        count: Count,
    ) -> Result<(Shot, ItemStream<Shot>), Error> {
        let shots = stream::iter((0..count.get()).map(|n| Ok(Shot(n))));
        Ok((Shot(0), item_stream(shots)))
    }

    async fn replay(
        &self,
        _cx: &CallContext,
        count: Count,
    ) -> Result<(Shot, ItemStream<Positioned<Shot>>), Error> {
        let shots = positioned(Session::new(SESSION, 0), count.get(), |n| (None, Shot(n)));
        Ok((Shot(0), item_stream(shots)))
    }

    async fn replay_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Shot>>, Error> {
        let shots = positioned(resumed(cursor)?, SHOTS, |n| (None, Shot(n)));
        Ok(item_stream(shots))
    }

    async fn history(&self, _cx: &CallContext) -> Result<ItemStream<Positioned<Shot>>, Error> {
        let shots = positioned(Session::new(SESSION, 0), SHOTS, |n| (None, Shot(n)));
        Ok(item_stream(shots.chain(stream::pending())))
    }

    async fn history_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Shot>>, Error> {
        let shots = positioned(resumed(cursor)?, SHOTS, |n| (None, Shot(n)));
        Ok(item_stream(shots.chain(stream::pending())))
    }

    async fn record(
        &self,
        _cx: &CallContext,
        count: Count,
    ) -> Result<Result<((), ItemStream<Positioned<Shot>>), ScopeError>, Error> {
        if count.get() == 0 {
            return Ok(Err(ScopeError::Nothing));
        }
        let shots = positioned(Session::new(SESSION, 0), count.get(), |n| (None, Shot(n)));
        Ok(Ok(((), item_stream(shots))))
    }

    async fn record_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Shot>>, Error> {
        Ok(item_stream(positioned(resumed(cursor)?, SHOTS, |n| {
            (None, Shot(n))
        })))
    }

    async fn samples(
        &self,
        _cx: &CallContext,
    ) -> Result<ItemStream<Positioned<Sample, DeviceMicros<u64>>>, Error> {
        let samples = positioned(Session::new(SESSION, 0), SHOTS, sample);
        Ok(item_stream(samples.chain(stream::pending())))
    }

    async fn samples_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Sample, DeviceMicros<u64>>>, Error> {
        let samples = positioned(resumed(cursor)?, SHOTS, sample);
        Ok(item_stream(samples.chain(stream::pending())))
    }

    async fn notes(
        &self,
        _cx: &CallContext,
        mut items: ItemSource<NoteOwned>,
    ) -> Result<(), Error> {
        while let Some(note) = next_item(&mut items).await {
            locked(&self.log).push(note);
        }
        Ok(())
    }

    async fn waveform(
        &self,
        _cx: &CallContext,
        mut items: ItemSource<TailBytesOwned>,
    ) -> Result<(), Error> {
        while let Some(bytes) = next_item(&mut items).await {
            locked(&self.log).push(NoteOwned {
                text: format!("{} bytes", bytes.0.len()),
                shot: None,
            });
        }
        Ok(())
    }

    async fn read_log(&self, _cx: &CallContext) -> Result<Vec<NoteOwned>, Error> {
        Ok(locked(&self.log).clone())
    }
}

impl Trigger for BenchTrigger {
    async fn read_edge(&self, _cx: &CallContext) -> Result<Edge, Error> {
        Ok(*self.0.borrow())
    }

    async fn write_edge(&self, _cx: &CallContext, edge: Edge) -> Result<(), Error> {
        self.0.send_replace(edge);
        Ok(())
    }

    async fn observe_edge(&self, _cx: &CallContext) -> Result<ItemStream<Edge>, Error> {
        Ok(changes(self.0.subscribe()))
    }
}

impl Channel for BenchChannel {
    async fn read_scale(&self, _cx: &CallContext) -> Result<Fixed<Volt, Milli, u16>, Error> {
        Ok(*locked(&self.scale))
    }

    async fn write_scale(
        &self,
        _cx: &CallContext,
        scale: Fixed<Volt, Milli, u16>,
    ) -> Result<(), CallError<ScopeError>> {
        if i32::from(scale.get()) > LEVEL_MAX.get() {
            return Err(CallError::Api(ScopeError::OverRange { max: LEVEL_MAX }));
        }
        *locked(&self.scale) = scale;
        Ok(())
    }

    async fn number(&self, _cx: &CallContext) -> Result<Shot, Error> {
        Ok(Shot(self.number))
    }
}

/// The server: every handler generated, forwarding to the shared [Bench].
pub mod server {
    use super::Bench;
    use std::sync::Arc;
    use wire_weaver::{EventWriter, MessageSink};
    use wire_weaver_client::in_process::TokioClock;
    use wire_weaver_server::byte_stream::{PreambleFraming, listen};
    use wire_weaver_server::local_socket::LocalSocketIncoming;
    use wire_weaver_server::sink::SinkLimits;
    use wire_weaver_server::{Backend, Connection, Pumps, Serves, ServesSinks};
    use ww_device::Instant;
    use ww_stream::observe::ObserveLimits;

    /// The longest message.
    const MESSAGE_LEN: usize = 4096;

    /// One connection's server.
    pub struct Server {
        bench: Arc<Bench>,
        pumps: Pumps,
        observe: api_impl::ObserveState,
        update_buf: Vec<u8>,
    }

    impl Server {
        fn new(bench: Arc<Bench>, connection: &Connection) -> Self {
            Server {
                bench,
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
        type Service = Bench;
        type Pumps = Pumps;

        fn service(&self) -> &Bench {
            &self.bench
        }

        fn pumps(&self) -> &Pumps {
            &self.pumps
        }
    }

    impl ServesSinks for Server {
        type Handle = Arc<Bench>;

        fn service_handle(&self) -> Arc<Bench> {
            self.bench.clone()
        }

        fn sink_limits(&self) -> SinkLimits {
            SinkLimits::new(8, 1024)
        }
    }

    impl Backend for Server {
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
            // a host that is gone takes no updates, its connection ends by itself
            let _ = self
                .poll_properties(out, medium, now.as_micros(), &mut buf)
                .await;
            self.update_buf = buf;
        }
    }

    /// What a client checks in link setup.
    fn link_config() -> ww_device::LinkConfig<'static> {
        ww_device::LinkConfig::new(
            local_socket_api::SCOPE_API_FULL_GID,
            local_socket_api::SCOPE_API_WIRE_VERSION,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        )
    }

    /// Serves a [Bench] to every program that connects to the local socket at `path`, forever; calls `listening`
    /// once they can.
    pub async fn serve(path: &std::path::Path, listening: impl FnOnce()) -> std::io::Result<()> {
        let clock = TokioClock::new();
        let socket = ww_local_socket::listen(path, false)?;
        let framing = PreambleFraming::new(env!("CARGO_PKG_VERSION"), MESSAGE_LEN);
        let listener = listen(LocalSocketIncoming::new(socket), framing, clock);
        let bench = Arc::new(Bench::default());
        listening();
        wire_weaver_server::Server::new(clock)
            .serve(
                link_config(),
                listener,
                move |connection: &Connection| Server::new(bench.clone(), connection),
                std::future::pending::<()>(),
            )
            .await
            .map_err(std::io::Error::other)
    }

    mod api_impl {
        wire_weaver::ww_codegen!(
            local_socket_api :: ScopeApi for super::Server,
            server = true,
            serve_trait = "local_socket_api::Scope",
        );
    }
}

/// The generated client, implementing [Scope].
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
            local_socket_api :: ScopeApi for super::Client,
            client = "std_client",
            impl_local_trait = "local_socket_api::Scope",
        );
    }
}
