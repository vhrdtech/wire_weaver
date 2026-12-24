//! A server generated with `serve_trait` (SRV-49): [Service] implements the local trait [Served], [server::Server]
//! has no handler written by hand, [client::Client] is the generated client implementing [Served] too. [not_send]
//! is the same without `Send` (SRV-73): state in `Rc` / `RefCell`, served on one thread. The sinks reach the
//! trait as item sources it reads (CLT-76).

use futures_lite::stream;
use serve_trait_api::{Gate, How, ServeError, Served, Tick};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use tokio::sync::{Notify, watch};
use wire_weaver::CallContext;
use wire_weaver::call::{CallError, Error, ItemSource, ItemStream, item_stream, next_item};
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::ww_api::ww_error::CommonErrorOwned;

/// Gates calls wait for, the property and what happened, in order.
pub struct Service {
    open: Mutex<Vec<Gate>>,
    opened: Notify,
    waiting: AtomicU32,
    mode: Mutex<Option<Gate>>,
    lamp: watch::Sender<Gate>,
    log: Mutex<Vec<String>>,
    /// The sinks read nothing while it is true.
    paused: watch::Sender<bool>,
}

impl Default for Service {
    fn default() -> Self {
        Service {
            open: Mutex::default(),
            opened: Notify::new(),
            waiting: AtomicU32::new(0),
            mode: Mutex::default(),
            lamp: watch::Sender::new(Gate(0)),
            log: Mutex::default(),
            paused: watch::Sender::new(false),
        }
    }
}

/// The gate `gates` holds now, then each new one, until its sender is gone.
fn gate_changes(
    gates: watch::Receiver<Gate>,
) -> impl futures_lite::Stream<Item = Result<Gate, Error>> {
    stream::unfold((gates, true), |(mut gates, first)| async move {
        if !first {
            gates.changed().await.ok()?;
        }
        let gate = *gates.borrow_and_update();
        Some((Ok(gate), (gates, false)))
    })
}

impl Service {
    /// Let the calls waiting for `gate` answer.
    pub fn open(&self, gate: Gate) {
        locked(&self.open).push(gate);
        self.opened.notify_waiters();
    }

    /// How many calls wait for a gate now.
    pub fn waiting(&self) -> u32 {
        self.waiting.load(Ordering::Acquire)
    }

    /// What happened, in order.
    pub fn log(&self) -> Vec<String> {
        locked(&self.log).clone()
    }

    /// Stop the sinks reading (`true`) or let them go on.
    pub fn pause(&self, paused: bool) {
        self.paused.send_replace(paused);
    }

    /// The next item of `items`, once the sinks are not paused.
    async fn next_unpaused<T>(&self, items: &mut ItemSource<T>) -> Option<T> {
        let mut paused = self.paused.subscribe();
        paused
            .wait_for(|paused| !*paused)
            .await
            .expect("the service owns the sender");
        next_item(items).await
    }

    fn note(&self, what: String) {
        locked(&self.log).push(what);
    }
}

/// Takes `m`; a poisoned lock panics, as the thread that poisoned it did.
fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock()
        .expect("lock poisoned: a thread panicked while holding it")
}

/// What `fail` answers for `how`, in both forms of the trait.
pub fn failed(how: How) -> Result<Gate, CallError<ServeError>> {
    match how {
        How::Not => Ok(Gate(0)),
        How::Api => Err(CallError::Api(ServeError::Refused)),
        How::Denied => Err(Error::denied("not you").into()),
        How::Internal => Err(Error::internal("broken").into()),
        How::Busy => Err(Error::common(CommonErrorOwned::Busy).into()),
        How::Unimplemented | How::Unknown(_) => Err(Error::unimplemented("not here").into()),
    }
}

/// Counts a call in `waiting` while it waits, also when the server drops it.
struct Waiting<'a>(&'a AtomicU32);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Served for Service {
    async fn wait(&self, _cx: &CallContext, gate: Gate) -> Result<Gate, Error> {
        self.waiting.fetch_add(1, Ordering::AcqRel);
        let _waiting = Waiting(&self.waiting);
        loop {
            let opened = self.opened.notified();
            tokio::pin!(opened);
            opened.as_mut().enable();
            if locked(&self.open).contains(&gate) {
                break;
            }
            opened.await;
        }
        self.note(format!("wait {} done", gate.0));
        Ok(gate)
    }

    async fn fail(&self, _cx: &CallContext, how: How) -> Result<Gate, CallError<ServeError>> {
        failed(how)
    }

    async fn read_mode(&self, _cx: &CallContext) -> Result<Gate, Error> {
        let mode = locked(&self.mode).unwrap_or(Gate(0));
        self.note(format!("read {}", mode.0));
        Ok(mode)
    }

    async fn write_mode(&self, _cx: &CallContext, mode: Gate) -> Result<(), Error> {
        *locked(&self.mode) = Some(mode);
        self.note(format!("write {}", mode.0));
        Ok(())
    }

    async fn read_lamp(&self, _cx: &CallContext) -> Result<Gate, Error> {
        Ok(*self.lamp.borrow())
    }

    async fn write_lamp(&self, _cx: &CallContext, lamp: Gate) -> Result<(), Error> {
        self.lamp.send_replace(lamp);
        Ok(())
    }

    async fn observe_lamp(&self, _cx: &CallContext) -> Result<ItemStream<Gate>, Error> {
        Ok(item_stream(gate_changes(self.lamp.subscribe())))
    }

    async fn ticks(
        &self,
        _cx: &CallContext,
        count: Tick,
    ) -> Result<Result<(Tick, ItemStream<Tick>), ServeError>, Error> {
        if count.0 == 0 {
            return Ok(Err(ServeError::Refused));
        }
        let items = stream::iter((0..count.0).map(|n| Ok(Tick(n))));
        Ok(Ok((count, item_stream(items))))
    }

    // --8<-- [start:sink]
    async fn notes(&self, _cx: &CallContext, mut items: ItemSource<Gate>) -> Result<(), Error> {
        while let Some(gate) = self.next_unpaused(&mut items).await {
            self.note(format!("note {}", gate.0));
        }
        self.note("notes end".to_owned());
        Ok(())
    }
    // --8<-- [end:sink]

    async fn plan(
        &self,
        _cx: &CallContext,
        mut items: ItemSource<TailBytesOwned>,
    ) -> Result<(), Error> {
        let (mut chunks, mut bytes) = (0, 0);
        while let Some(chunk) = self.next_unpaused(&mut items).await {
            chunks += 1;
            bytes += chunk.0.len();
        }
        self.note(format!("plan {bytes} bytes in {chunks} chunks"));
        Ok(())
    }
}

/// The server: every handler generated, forwarding to the shared [Service].
pub mod server {
    use super::Service;
    use std::sync::Arc;
    use wire_weaver::{EventWriter, MessageSink};
    use wire_weaver_server::sink::SinkLimits;
    use wire_weaver_server::{Backend, Connection, Pumps, Serves, ServesSinks};
    use ww_device::Instant;
    use ww_stream::observe::ObserveLimits;

    /// One connection's server.
    pub struct Server {
        service: Arc<Service>,
        pumps: Pumps,
        observe: api_impl::ObserveState,
        update_buf: Vec<u8>,
    }

    impl Server {
        /// The server of `connection`, forwarding to `service`.
        pub fn new(service: Arc<Service>, connection: &Connection) -> Self {
            Server {
                service,
                pumps: connection.pumps.clone(),
                observe: api_impl::ObserveState::new(ObserveLimits::DEFAULT),
                update_buf: vec![0; crate::levels::server::MESSAGE_LEN],
            }
        }

        fn observe_state(&mut self) -> &mut api_impl::ObserveState {
            &mut self.observe
        }
    }

    impl Serves for Server {
        type Service = Service;
        type Pumps = Pumps;

        fn service(&self) -> &Service {
            &self.service
        }

        fn pumps(&self) -> &Pumps {
            &self.pumps
        }
    }

    // --8<-- [start:serves_sinks]
    /// Two notes or 64 bytes of a plan wait for the service, so that a test sees the back pressure.
    pub const SINK_LIMITS: SinkLimits = SinkLimits::new(2, 64);

    impl ServesSinks for Server {
        type Handle = Arc<Service>;

        fn service_handle(&self) -> Arc<Service> {
            self.service.clone()
        }

        fn sink_limits(&self) -> SinkLimits {
            SINK_LIMITS
        }
    }
    // --8<-- [end:serves_sinks]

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
            let _ = self
                .poll_properties(out, medium, now.as_micros(), &mut buf)
                .await;
            self.update_buf = buf;
        }
    }

    /// What a client checks in link setup.
    pub fn link_config() -> ww_device::LinkConfig<'static> {
        ww_device::LinkConfig::new(
            serve_trait_api::SERVE_TRAIT_FULL_GID,
            serve_trait_api::SERVE_TRAIT_WIRE_VERSION,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        )
    }

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            serve_trait_api :: ServeTrait for super::Server,
            server = true,
            serve_trait = "serve_trait_api::Served",
        );
    }
}

/// The generated client, implementing [Served].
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
            serve_trait_api :: ServeTrait for super::Client,
            client = "std_client",
            impl_local_trait = "serve_trait_api::Served",
        );
    }
}

pub mod batched;
pub mod feed;
pub mod flood;
pub mod levels;
pub mod not_send;

#[cfg(test)]
mod alias_tests;
#[cfg(test)]
mod batched_tests;
#[cfg(test)]
mod beside_tests;
#[cfg(test)]
mod by_path_tests;
#[cfg(test)]
mod feed_tests;
#[cfg(test)]
mod flood_tests;
#[cfg(test)]
mod levels_tests;
#[cfg(test)]
mod not_send_tests;
#[cfg(test)]
mod observe_path_tests;
#[cfg(test)]
mod promise_tests;
#[cfg(test)]
mod tests;
