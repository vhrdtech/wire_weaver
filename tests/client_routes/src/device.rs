//! The board under test: it serves every route of the API, and does what a test asks through its [Handle].

use std::cell::{Ref, RefCell};
use std::rc::Rc;

use board_sim::tasks::Mailbox;
use client_routes_api::{
    Mode, PeriodError, Point, ROUTES_FULL_GID, ROUTES_WIRE_VERSION, Reading, Sample,
};
use embassy_futures::select::{Either, select};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::Error as ShrinkWrapError;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::ww_version::FullVersion;
use ww_client_server::{ResourceIndex, StreamSideband};
use ww_device::link::SessionKey;
use ww_device::{Clock, Instant, MessageRx, MessageTx, Server};
use ww_si::{Micros, Millis, Second};
use ww_stream::batch::{DEFAULT_POLICY, Scratch, scratch_bytes};
use ww_stream::observe::ObserveLimits;
use ww_stream::sink::SinkCredit;
use ww_stream::store::RamRing;
use ww_stream::tx::{Counted, Reliable};

pub mod api_impl {
    wire_weaver::ww_codegen!(
        client_routes_api :: Routes for super::Board,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "mode=value_on_changed, _=get_set",
        observe_batch = 8,
        observe_outbox = 512,
    );
}

/// Samples in one batch, and the bytes their columns are rebuilt in.
const BATCH: usize = 8;
const SCRATCH: usize = scratch_bytes::<Second>(BATCH);
/// Bytes the board has for unacknowledged samples.
const STORE: usize = 1024;
/// Bytes the board takes of a credit sink before the test frees them.
pub const CREDIT: u32 = 64;
/// How often the board looks after its streams.
const TICK: Micros<u64> = Micros::new(5_000);

const LIMITS: ObserveLimits = ObserveLimits {
    min_period_us: 100,
    default_budget: 100_000,
    max_level_budget: 1_000_000,
    total_budget: 2_000_000,
    timestamps: true,
    samples_max_age_us: (1_000, 1_000_000),
    samples_min_every_us: 10,
};

/// What a test has the board do.
#[derive(Clone, Debug)]
pub enum Do {
    /// Sends one item of `readings`.
    Reading(Reading),
    /// Ends `readings`.
    EndReadings,
    Raw(Vec<u8>),
    Channel(u32, Reading),
    Rx(Vec<u8>),
    /// Loses this many bytes of `rx` before they are sent.
    LoseRx(u64),
    /// Puts this many samples into the store of `samples`; they count up.
    Samples(u32),
    /// Loses this many samples before they are stored.
    LoseSamples(u64),
    /// Takes these samples of `current`, 1 ms apart.
    Current(Vec<Reading>),
    Mode(Mode),
    Position(i32),
    Moving(bool),
    /// Has room again for this many bytes of `image`.
    FreeImage(u32),
}

/// What a board saw.
#[derive(Default, Debug)]
pub struct Seen {
    /// Streams and sinks, in the order they were opened, and closed.
    pub opened: Vec<&'static str>,
    pub closed: Vec<&'static str>,
    pub log: Vec<Vec<u8>>,
    pub image: Vec<u8>,
    pub points: Vec<Point>,
}

/// The board, for the test.
#[derive(Clone)]
pub struct Handle {
    todo: Mailbox<Do>,
    seen: Rc<RefCell<Seen>>,
}

impl Handle {
    pub fn ask(&self, what: Do) {
        self.todo.push(what);
    }

    pub fn seen(&self) -> Ref<'_, Seen> {
        self.seen.borrow()
    }
}

pub struct Board {
    pub handle: Handle,
    /// Has room for `image` at once, not when the test says so.
    pub frees_image: bool,
    rx_stream: Counted,
    samples_stream: Reliable<RamRing<STORE>>,
    sample_count: u32,
    current: Reading,
    mode: Mode,
    position: i32,
    is_moving: bool,
    image_credit: SinkCredit,
    points_credit: SinkCredit,
    stream_sessions: u32,
    observe: Box<api_impl::ObserveState>,
    scratch: Box<Scratch<SCRATCH>>,
}

impl Board {
    pub fn new() -> Self {
        Self {
            handle: Handle {
                todo: Mailbox::new(),
                seen: Rc::default(),
            },
            frees_image: true,
            rx_stream: Counted::new(),
            samples_stream: Reliable::new(RamRing::new()),
            sample_count: 0,
            current: Reading::new(0),
            mode: Mode::Idle,
            position: 0,
            is_moving: false,
            image_credit: SinkCredit::new(CREDIT),
            points_credit: SinkCredit::new(CREDIT),
            stream_sessions: 0,
            observe: Box::new(api_impl::ObserveState::new(
                LIMITS,
                api_impl::ObserveBatches::new(DEFAULT_POLICY),
            )),
            scratch: Box::new(Scratch::new()),
        }
    }

    fn opened(&self, name: &'static str) {
        self.handle.seen.borrow_mut().opened.push(name);
    }

    fn closed(&self, name: &'static str) {
        self.handle.seen.borrow_mut().closed.push(name);
    }

    fn sink_sideband(&self, name: &'static str, sideband: StreamSideband) {
        match sideband {
            StreamSideband::Open => self.opened(name),
            StreamSideband::Close => self.closed(name),
            _ => {}
        }
    }

    /// Does what the test asked for, at `now`.
    pub async fn act(&mut self, what: Do, now: Instant, out: &mut impl EventOut) {
        let ser = api_impl::stream_data_ser();
        let sent = match what {
            Do::Reading(value) => ser.readings_send(&value, out).await,
            Do::EndReadings => ser.readings_sideband_send(StreamSideband::Close, out).await,
            Do::Raw(bytes) => ser.raw_send(&bytes, out).await,
            Do::Channel(nth, value) => ser.channels_send(nth, &value, out).await,
            Do::Rx(bytes) => {
                let units = bytes.len() as u64;
                ser.rx_send(&mut self.rx_stream, &bytes, units, None, out)
                    .await
            }
            Do::LoseRx(units) => {
                self.rx_stream.lost(units);
                Ok(())
            }
            Do::Samples(count) => {
                for _ in 0..count {
                    let nth = self.sample_count;
                    self.sample_count += 1;
                    let value = Reading::new(nth as i16);
                    let sample = Sample { nth, value };
                    let mut buf = [0; 64];
                    ser.samples_push(&mut self.samples_stream, &sample, 1, None, &mut buf)
                        .await
                        .expect("a sample fits");
                }
                Ok(())
            }
            Do::LoseSamples(units) => {
                self.samples_stream.lost(units);
                Ok(())
            }
            Do::Current(values) => {
                for (nth, current) in values.into_iter().enumerate() {
                    let t = now.as_micros() as u32 + nth as u32 * 1000;
                    let samples = api_impl::RoutesSamples { current };
                    self.observe
                        .samplers()
                        .root
                        .sample(Second::micro(t), samples);
                    self.current = current;
                }
                self.mark_changed_current();
                Ok(())
            }
            Do::Mode(mode) => {
                self.mode = mode;
                self.mark_changed_mode();
                Ok(())
            }
            Do::Position(position) => {
                self.position = position;
                self.mark_changed_axis_position();
                Ok(())
            }
            Do::Moving(is_moving) => {
                self.is_moving = is_moving;
                self.mark_changed_axis_is_moving();
                Ok(())
            }
            Do::FreeImage(bytes) => {
                self.image_credit.free(bytes);
                Ok(())
            }
        };
        sent.expect("an event fits");
    }

    /// Sends what is due at `now`.
    pub async fn poll(&mut self, now: Instant, out: &mut impl EventOut) {
        let mut buf = [0; 256];
        let mut scratch = std::mem::replace(&mut self.scratch, Box::new(Scratch::new()));
        self.poll_properties(out, (), now.as_micros(), &mut buf, &mut scratch)
            .await
            .expect("an update fits");
        self.scratch = scratch;
        self.poll_streams(out, now.as_micros() / 1000, &mut buf, 1024)
            .await
            .expect("a sample fits");
    }

    async fn echo(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        at: Reading,
    ) -> RpcResult<Reading> {
        Ready(at)
    }

    async fn readings(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        every: Millis<u16>,
    ) -> RpcResult<Result<Millis<u16>, wire_weaver::Error<'_, PeriodError>>> {
        if every == Millis::new(0) {
            return Ready(Err(PeriodError::Zero.into()));
        }
        self.opened("readings");
        // it can't go slower
        Ready(Ok(every.min(Millis::new(1000))))
    }

    async fn close_readings(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        self.closed("readings");
    }

    async fn sideband_readings(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _sideband: StreamSideband,
    ) -> Option<StreamSideband> {
        None
    }

    async fn raw(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        self.opened("raw");
        Ready(())
    }

    async fn close_raw(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        self.closed("raw");
    }

    async fn sideband_raw(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _sideband: StreamSideband,
    ) -> Option<StreamSideband> {
        None
    }

    fn valid_indices_root_channels(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..2)
    }

    async fn channels(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> RpcResult<()> {
        self.opened("channels");
        Ready(())
    }

    async fn close_channels(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _index_chain: [ResourceIndex; 1],
    ) {
        self.closed("channels");
    }

    async fn sideband_channels(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _index_chain: [ResourceIndex; 1],
        _sideband: StreamSideband,
    ) -> Option<StreamSideband> {
        None
    }

    async fn rx(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        self.opened("rx");
        Ready(())
    }

    async fn close_rx(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        self.closed("rx");
    }

    async fn stream_rx(&mut self) -> &mut Counted {
        &mut self.rx_stream
    }

    async fn samples(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        every: Millis<u16>,
    ) -> RpcResult<Result<Millis<u16>, wire_weaver::Error<'_, PeriodError>>> {
        if every == Millis::new(0) {
            return Ready(Err(PeriodError::Zero.into()));
        }
        self.opened("samples");
        Ready(Ok(every))
    }

    async fn close_samples(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        self.closed("samples");
    }

    async fn stream_samples(&mut self) -> &mut Reliable<RamRing<STORE>> {
        &mut self.samples_stream
    }

    async fn late(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        self.opened("late");
        Ready(())
    }

    async fn close_late(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        self.closed("late");
    }

    async fn sideband_late(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _sideband: StreamSideband,
    ) -> Option<StreamSideband> {
        None
    }

    async fn get_current(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Reading, CommonError<'_>> {
        Value(self.current)
    }

    async fn changed_mode(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

    async fn get_axis_position(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<i32, CommonError<'_>> {
        Value(self.position)
    }

    async fn get_axis_is_moving(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        Value(self.is_moving)
    }

    async fn sideband_log(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        sideband: StreamSideband,
    ) -> Option<StreamSideband> {
        self.sink_sideband("log", sideband);
        // its answer to the open is a sideband event
        Some(sideband)
    }

    async fn write_log(&mut self, _cx: &mut Context<'_, impl EventOut>, data: &TailBytes<'_>) {
        self.handle.seen.borrow_mut().log.push(data.0.to_vec());
    }

    fn credit_image(&mut self) -> &mut SinkCredit {
        &mut self.image_credit
    }

    async fn sideband_image(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        sideband: StreamSideband,
    ) -> Option<StreamSideband> {
        self.sink_sideband("image", sideband);
        None
    }

    async fn write_image(&mut self, _cx: &mut Context<'_, impl EventOut>, data: &TailBytes<'_>) {
        self.handle.seen.borrow_mut().image.extend(data.0);
        if self.frees_image {
            self.image_credit.free(data.0.len() as u32);
        }
    }

    fn credit_points(&mut self) -> &mut SinkCredit {
        &mut self.points_credit
    }

    async fn sideband_points(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        sideband: StreamSideband,
    ) -> Option<StreamSideband> {
        self.sink_sideband("points", sideband);
        None
    }

    async fn write_points(&mut self, _cx: &mut Context<'_, impl EventOut>, value: Point) {
        self.handle.seen.borrow_mut().points.push(value);
        self.points_credit.free(size_of::<Point>() as u32);
    }

    fn new_stream_session(&mut self) -> u32 {
        self.stream_sessions += 1;
        self.stream_sessions
    }

    fn observe_state(&mut self) -> &mut api_impl::ObserveState {
        &mut self.observe
    }
}

impl WireWeaverAsyncApiBackend for Board {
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

    fn version(&self) -> FullVersion<'_> {
        ROUTES_FULL_GID
    }
}

/// The loop of the board.
pub async fn serve<Tx, Rx, C>(
    tx: Tx,
    rx: Rx,
    clock: impl Fn() -> C,
    wire: wire_weaver::ww_version::WireVersion,
    mut board: Board,
) where
    Tx: MessageTx<Key = Rx::Key>,
    Rx: MessageRx<Key: SessionKey>,
    C: Clock,
{
    let (mut scratch, mut events) = ([0; 512], [0; 512]);
    let config = ww_device::LinkConfig::new(
        ROUTES_FULL_GID,
        wire,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let time = clock();
    let mut server = Server::new(config, tx, rx, clock(), &mut scratch, &mut events);
    let todo = board.handle.todo.clone();
    loop {
        let now = time.now();
        if server.is_up() {
            board.poll(now, &mut server.sink()).await;
        }
        let tick = Instant::from_micros(now.as_micros() + TICK.get());
        match select(server.wait_until(Some(tick)), todo.take()).await {
            Either::First(ready) => {
                server.handle(ready, &mut board).await;
            }
            Either::Second(what) => board.act(what, time.now(), &mut server.sink()).await,
        }
    }
}

/// The wire version the board has unless a test says otherwise.
pub const WIRE: wire_weaver::ww_version::WireVersion = ROUTES_WIRE_VERSION;
