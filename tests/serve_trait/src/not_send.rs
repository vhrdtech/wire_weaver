//! A service whose state is `Rc` / `RefCell`, implementing [LocalServed], the trait without `Send` (SRV-73), served
//! with [LocalPumps](wire_weaver_server::LocalPumps) and called through the generated client.

use futures_lite::{StreamExt, stream};
use serve_trait_api::{Gate, How, LocalServed, ServeError, Tick};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use tokio::sync::watch;
use wire_weaver::CallContext;
use wire_weaver::call::{
    CallError, Error, LocalItemSource, LocalItemStream, local_item_stream, next_item,
};
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;

/// The property, what happened in order and how many stream items were made, none of it `Send`.
pub struct LocalService {
    mode: RefCell<Option<Gate>>,
    lamp: watch::Sender<Gate>,
    log: RefCell<Vec<String>>,
    /// Shared with the item streams, so they are not `Send` either.
    ticks_made: Rc<Cell<u32>>,
}

impl Default for LocalService {
    fn default() -> Self {
        LocalService {
            mode: RefCell::default(),
            lamp: watch::Sender::new(Gate(0)),
            log: RefCell::default(),
            ticks_made: Rc::default(),
        }
    }
}

impl LocalService {
    /// What happened, in order.
    pub fn log(&self) -> Vec<String> {
        self.log.borrow().clone()
    }

    /// How many stream items were made, by every stream.
    pub fn ticks_made(&self) -> u32 {
        self.ticks_made.get()
    }
}

impl LocalServed for LocalService {
    async fn wait(&self, _cx: &CallContext, gate: Gate) -> Result<Gate, Error> {
        // an `Rc` held across an await: the future is not `Send`
        let made = self.ticks_made.clone();
        futures_lite::future::yield_now().await;
        self.log
            .borrow_mut()
            .push(format!("wait {} after {} ticks", gate.0, made.get()));
        Ok(gate)
    }

    async fn fail(&self, _cx: &CallContext, how: How) -> Result<Gate, CallError<ServeError>> {
        crate::failed(how)
    }

    async fn read_mode(&self, _cx: &CallContext) -> Result<Gate, Error> {
        let mode = self.mode.borrow().unwrap_or(Gate(0));
        self.log.borrow_mut().push(format!("read {}", mode.0));
        Ok(mode)
    }

    async fn write_mode(&self, _cx: &CallContext, mode: Gate) -> Result<(), Error> {
        *self.mode.borrow_mut() = Some(mode);
        self.log.borrow_mut().push(format!("write {}", mode.0));
        Ok(())
    }

    async fn read_lamp(&self, _cx: &CallContext) -> Result<Gate, Error> {
        Ok(*self.lamp.borrow())
    }

    async fn write_lamp(&self, _cx: &CallContext, lamp: Gate) -> Result<(), Error> {
        self.lamp.send_replace(lamp);
        Ok(())
    }

    async fn observe_lamp(&self, _cx: &CallContext) -> Result<LocalItemStream<Gate>, Error> {
        Ok(local_item_stream(crate::gate_changes(
            self.lamp.subscribe(),
        )))
    }

    // --8<-- [start:ticks]
    async fn ticks(
        &self,
        _cx: &CallContext,
        count: Tick,
    ) -> Result<Result<(Tick, LocalItemStream<Tick>), ServeError>, Error> {
        if count.0 == 0 {
            return Ok(Err(ServeError::Refused));
        }
        let made = self.ticks_made.clone();
        let items = stream::iter(0..count.0).map(move |n| {
            made.set(made.get() + 1);
            Ok(Tick(n))
        });
        Ok(Ok((count, local_item_stream(items))))
    }
    // --8<-- [end:ticks]

    async fn notes(
        &self,
        _cx: &CallContext,
        mut items: LocalItemSource<Gate>,
    ) -> Result<(), Error> {
        while let Some(gate) = next_item(&mut items).await {
            self.log.borrow_mut().push(format!("note {}", gate.0));
        }
        self.log.borrow_mut().push("notes end".to_owned());
        Ok(())
    }

    async fn plan(
        &self,
        _cx: &CallContext,
        mut items: LocalItemSource<TailBytesOwned>,
    ) -> Result<(), Error> {
        let mut bytes = 0;
        while let Some(chunk) = next_item(&mut items).await {
            bytes += chunk.0.len();
        }
        self.log.borrow_mut().push(format!("plan {bytes} bytes"));
        Ok(())
    }
}

/// The server: every handler generated, forwarding to the shared [LocalService].
pub mod server {
    use super::LocalService;
    use std::rc::Rc;
    use wire_weaver::{EventWriter, MessageSink};
    use wire_weaver_server::{Backend, LocalConnection, LocalPumps, Serves, ServesSinks};
    use ww_device::Instant;
    use ww_stream::observe::ObserveLimits;

    // --8<-- [start:server]
    /// One connection's server.
    pub struct Server {
        service: Rc<LocalService>,
        pumps: LocalPumps,
        observe: api_impl::ObserveState,
        update_buf: Vec<u8>,
    }

    impl Server {
        /// The server of `connection`, forwarding to `service`.
        pub fn new(service: Rc<LocalService>, connection: &LocalConnection) -> Self {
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
        type Service = LocalService;
        type Pumps = LocalPumps;

        fn service(&self) -> &LocalService {
            &self.service
        }

        fn pumps(&self) -> &LocalPumps {
            &self.pumps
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
            let _ = self
                .poll_properties(out, medium, now.as_micros(), &mut buf)
                .await;
            self.update_buf = buf;
        }
    }
    // --8<-- [end:server]

    impl ServesSinks for Server {
        type Handle = Rc<LocalService>;

        fn service_handle(&self) -> Rc<LocalService> {
            self.service.clone()
        }
    }

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            serve_trait_api :: ServeTrait for super::Server,
            server = true,
            serve_trait = "serve_trait_api::LocalServed",
        );
    }
}

/// The generated client, implementing [LocalServed].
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
        // --8<-- [start:client]
        wire_weaver::ww_codegen!(
            serve_trait_api :: ServeTrait for super::Client,
            client = "std_client",
            impl_local_trait = "serve_trait_api::LocalServed",
            local_trait_send = false,
        );
        // --8<-- [end:client]
    }
}
