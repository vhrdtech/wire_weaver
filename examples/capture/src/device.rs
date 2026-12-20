//! The simulated analyzer. Its inputs follow a binary counter, so sample `i` of a recording reads `i % 256` and a
//! host can check a recording sample by sample.

use std::future::Future;
use std::pin::pin;
use std::time::Duration;

use capture_api::{CaptureError, Edge, StreamActual, StreamConfig};
use embassy_futures::select::{Either, select};
use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::prelude::*;
use ww_device::{
    Clock, Instant, LinkConfig, LinkEvent, MessageRx, MessageTx, Server, SessionEvent, SessionKey,
};
use ww_si::prefix::{Milli, One};
use ww_si::units::{Hertz, Sample, Volt};
use ww_si::{Fixed, Index, Range, Second};
use ww_stream::batch::{DEFAULT_POLICY, Scratch, scratch_bytes};
use ww_stream::observe::ObserveLimits;
use ww_stream::store::RamRing;
use ww_stream::tx::{Counted, Reliable};

/// Edges of one burst the simulated device holds; those past it are counted as lost.
pub const EDGES_PER_BURST_MAX: usize = 8;
/// Samples in one block of the recording.
const BLOCK_LEN: u32 = 64;
/// Bytes of the store of the recording.
const STORE_LEN: usize = 8 * 1024;
/// How often the recording sends what its store holds while a host is there.
const STREAM_PERIOD: Duration = Duration::from_millis(5);
/// Bytes of recording sent per turn of the event loop at most.
const STREAM_BUDGET_LEN: usize = 2048;
/// Room for one event of a stream or an observed level.
const EVENT_BUF_LEN: usize = 512;
/// The clock the sample rate is divided from, in Hz.
const SAMPLE_CLOCK: Fixed<Hertz, One, u32> = Fixed::new(24_000_000);
/// Supply voltage of the simulated target, in mV.
const VIO: Millivolts = Millivolts::new(3300);
/// Threshold after reset, in mV.
const THRESHOLD_AT_RESET_MV: u16 = 1650;
/// Scratch for one column of a batch of observed samples: the times are the widest.
const SCRATCH_LEN: usize = scratch_bytes::<Second>(api_impl::OBSERVE_BATCH);

type Millivolts = Fixed<Volt, Milli, u16>;
type Threshold = Fixed<Volt, Milli, u16, Range<0, 5000>>;

/// The simulated logic analyzer: the server state that the generated code dispatches to.
pub struct SimAnalyzer {
    // --8<-- [start:state]
    /// Counted: it only numbers the edges and counts the lost ones.
    edges_stream: Counted,
    /// Reliable: it keeps every block in its store until the host acknowledges it.
    samples_stream: Reliable<RamRing<STORE_LEN>>,
    sessions: u32,
    // --8<-- [end:state]
    observe: api_impl::ObserveState,
    /// Rate of the open recording, in Hz.
    rate_hz: u32,
    trigger: u8,
    /// Samples recorded since the recording was opened.
    recorded: u32,
    threshold: Threshold,
    /// Supply measurements taken, which the simulated ripple follows.
    vio_reads: u32,
    vio_mv: u16,
    /// Now on the server's clock, set by [serve] before each handler runs.
    now: Instant,
    buf: [u8; EVENT_BUF_LEN],
    scratch: Scratch<SCRATCH_LEN>,
}

impl Default for SimAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl SimAnalyzer {
    /// An analyzer with no recording open and a threshold of 1.65 V.
    pub fn new() -> Self {
        SimAnalyzer {
            edges_stream: Counted::new(),
            samples_stream: Reliable::new(RamRing::new()),
            sessions: 0,
            // --8<-- [start:batches]
            observe: api_impl::ObserveState::new(
                ObserveLimits::DEFAULT,
                api_impl::ObserveBatches::new(DEFAULT_POLICY),
            ),
            // --8<-- [end:batches]
            rate_hz: SAMPLE_CLOCK.get(),
            trigger: 0,
            recorded: 0,
            threshold: Threshold::bounded(THRESHOLD_AT_RESET_MV),
            vio_reads: 0,
            vio_mv: VIO.get(),
            now: Instant::from_micros(0),
            buf: [0; EVENT_BUF_LEN],
            scratch: Scratch::new(),
        }
    }

    /// The link configuration a transport needs to serve this API.
    pub fn link_config() -> LinkConfig<'static> {
        LinkConfig::new(
            capture_api::CAPTURE_FULL_GID,
            capture_api::CAPTURE_WIRE_VERSION,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        )
    }

    /// The inputs at sample `at`: the bits of a counter, all low while the threshold is not below the supply.
    fn inputs(&self, at: u32) -> u8 {
        if self.threshold.get() < VIO.get() {
            at.to_le_bytes()[0]
        } else {
            0
        }
    }

    /// Device time of sample `at` of a burst that started now at sample `first`.
    fn sample_time(&self, first: u32, at: u32) -> Second {
        let since_us = u64::from(at - first) * 1_000_000 / u64::from(self.rate_hz);
        Second::micro(self.now.as_micros() + since_us)
    }

    // --8<-- [start:vio_sample]
    /// Measures the supply: 3.3 V with a ripple of up to 15 mV.
    fn measure_vio(&mut self, t: Second) {
        let ripple_mv = u16::from(self.vio_reads.to_le_bytes()[0] % 4) * 5;
        self.vio_mv = VIO.get() - ripple_mv;
        self.vio_reads = self.vio_reads.wrapping_add(1);
        self.observe.samplers().root.sample(
            t,
            api_impl::CaptureSamples {
                vio: Millivolts::new(self.vio_mv),
            },
        );
    }
    // --8<-- [end:vio_sample]

    // --8<-- [start:samples]
    async fn samples(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        config: StreamConfig,
    ) -> RpcResult<Result<StreamActual, wire_weaver::Error<'_, CaptureError>>> {
        if config.rate.get() > SAMPLE_CLOCK.get() {
            return Ready(Err(CaptureError::RateTooHigh.into()));
        }
        // the sample clock divided by a whole number: the nearest rate that is not above the one asked for
        let divider = SAMPLE_CLOCK.get().div_ceil(config.rate.get());
        self.rate_hz = SAMPLE_CLOCK.get() / divider;
        self.trigger = config.trigger.get();
        self.recorded = 0;
        Ready(Ok(StreamActual {
            rate: Fixed::<Hertz, One, u32>::new(self.rate_hz),
        }))
    }

    async fn close_samples(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

    async fn stream_samples(&mut self) -> &mut Reliable<RamRing<STORE_LEN>> {
        &mut self.samples_stream
    }

    /// A new session number for a stream that is opened. A firmware puts a boot counter into the high bits, so
    /// that a cursor from before a reboot never matches.
    fn new_stream_session(&mut self) -> u32 {
        self.sessions = self.sessions.wrapping_add(1);
        self.sessions
    }
    // --8<-- [end:samples]

    async fn edges(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        Ready(())
    }

    async fn close_edges(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

    async fn stream_edges(&mut self) -> &mut Counted {
        &mut self.edges_stream
    }

    // --8<-- [start:record]
    async fn record(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        count: Fixed<Sample, One, u16, Range<1, 4096>>,
    ) -> RpcResult<Result<(), CommonError<'_>>> {
        if self.samples_stream.session().is_none() {
            return Ready(Err(CommonError::WrongState {
                reason: Detail::text("the recording was never opened"),
            }));
        }
        let first = self.recorded;
        let end = first.saturating_add(u32::from(count.get()));
        let ser = api_impl::stream_data_ser();
        let mut at = first;
        while at < end {
            let len = BLOCK_LEN.min(end - at);
            let block: Vec<u8> = (at..at + len).map(|i| self.inputs(i)).collect();
            let t = self.sample_time(first, at);
            self.measure_vio(t);
            // into the store, not onto the link; a block the full store refuses is counted as lost
            let pushed = ser
                .samples_push(
                    &mut self.samples_stream,
                    &block,
                    u64::from(len),
                    Some(t),
                    &mut self.buf,
                )
                .await;
            if pushed.is_err() {
                return Ready(Err(CommonError::Fault { code: 1 }));
            }
            at += len;
        }
        self.recorded = end;
        self.send_edges(first, end, cx).await;
        Ready(Ok(()))
    }
    // --8<-- [end:record]

    // --8<-- [start:edges]
    /// Sends the edges of the trigger input in samples `first..end`: the first [EDGES_PER_BURST_MAX], while the
    /// rest overflow and are counted.
    async fn send_edges(&mut self, first: u32, end: u32, out: &mut impl EventOut) {
        let bit = 1 << self.trigger;
        let changed: Vec<u32> = (first.max(1)..end)
            .filter(|at| (self.inputs(*at) ^ self.inputs(at - 1)) & bit != 0)
            .collect();
        let ser = api_impl::stream_data_ser();
        for at in changed.iter().take(EDGES_PER_BURST_MAX) {
            let edge = Edge {
                at: Index::new(*at),
                rising: self.inputs(*at) & bit != 0,
            };
            let t = self.sample_time(first, *at);
            // an edge the link refuses is counted as lost, so the error needs no handling
            _ = ser
                .edges_send(&mut self.edges_stream, &edge, 1, Some(t), out)
                .await;
        }
        let dropped = changed.len().saturating_sub(EDGES_PER_BURST_MAX);
        self.edges_stream.lost(dropped as u64);
    }
    // --8<-- [end:edges]

    async fn get_vio(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Millivolts, CommonError<'_>> {
        GetResult::Value(Millivolts::new(self.vio_mv))
    }

    async fn set_threshold(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: Threshold,
    ) -> SetResult<CommonError<'_>> {
        self.threshold = value;
        SetResult::Set
    }

    async fn get_threshold(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Threshold, CommonError<'_>> {
        GetResult::Value(self.threshold)
    }

    fn observe_state(&mut self) -> &mut api_impl::ObserveState {
        &mut self.observe
    }

    // --8<-- [start:poll]
    /// Sends what is due at [Self::now]: blocks from the store, and observed values.
    async fn send_due(&mut self, out: &mut impl EventOut) {
        let now = self.now;
        let mut buf = [0; EVENT_BUF_LEN];
        _ = self
            .poll_streams(out, now.as_micros() / 1000, &mut buf, STREAM_BUDGET_LEN)
            .await;
        let mut scratch = std::mem::replace(&mut self.scratch, Scratch::new());
        _ = self
            .poll_properties(out, (), now.as_micros(), &mut buf, &mut scratch)
            .await;
        self.scratch = scratch;
    }

    /// The next time the analyzer has something to send on its own.
    fn next_wake(&mut self) -> Instant {
        let stream = self.now + STREAM_PERIOD;
        match self.observe.next_wake(self.now.as_micros()) {
            Some(observe) => stream.min(Instant::from_micros(observe)),
            None => stream,
        }
    }
    // --8<-- [end:poll]
}

mod api_impl {
    wire_weaver::ww_codegen!(
        capture_api :: Capture for super::SimAnalyzer,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
        introspect = "with_docs",
    );
}

impl WireWeaverAsyncApiBackend for SimAnalyzer {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], shrink_wrap::Error> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        capture_api::CAPTURE_FULL_GID
    }
}

// --8<-- [start:serve]
/// Serves `device` on `server` until `stop` resolves.
pub(crate) async fn serve<
    Tx: MessageTx<Key = Rx::Key>,
    Rx: MessageRx<Key: SessionKey>,
    C: Clock,
    const N: usize,
>(
    server: &mut Server<'_, Tx, Rx, C, (), N>,
    device: &mut SimAnalyzer,
    stop: impl Future<Output = ()>,
) {
    let mut stop = pin!(stop);
    loop {
        device.now = server.now();
        let at = server.is_up().then(|| device.next_wake());
        let ready = match select(server.wait_until(at), &mut stop).await {
            Either::First(ready) => ready,
            Either::Second(()) => return,
        };
        device.now = server.now();
        if !ready.is_due()
            && let Some(SessionEvent {
                event: LinkEvent::Down(_),
                ..
            }) = server.handle(ready, device).await
        {
            // stop sending; the store keeps the recording for the host's resume
            device.samples_stream.detach();
            device.edges_stream.detach();
        }
        if server.is_up() {
            device.send_due(&mut server.sink()).await;
        }
    }
}
// --8<-- [end:serve]
