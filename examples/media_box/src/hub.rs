//! The home hub: serves `media_hub_api` on a local socket, as a process of its own.

use std::path::Path;
use std::sync::{Arc, Mutex};

use media_hub_api::Brightness;
use wire_weaver::prelude::*;
use wire_weaver::{EventWriter, MessageSink, Peer};
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_server::Server;
use wire_weaver_server::byte_stream::{PreambleFraming, listen};
use wire_weaver_server::local_socket::LocalSocketIncoming;
use ww_device::Instant;

/// The lamp, shared by every connection to the hub.
#[derive(Debug)]
pub struct LampState {
    /// Whether it is on.
    pub on: bool,
    /// How bright it is while on.
    pub brightness: Brightness,
}

/// The backend of one connection to the hub.
pub struct Hub {
    lamp: Arc<Mutex<LampState>>,
    observe: api_impl::ObserveState,
}

// --8<-- [start:handlers]
impl Hub {
    async fn lamp_toggle(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<bool> {
        let on = {
            let mut lamp = self
                .lamp
                .lock()
                .expect("no handler panics with the lamp held");
            lamp.on = !lamp.on;
            lamp.on
        };
        self.mark_changed_lamp_on();
        Ready(on)
    }

    async fn get_lamp_on(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        Value(
            self.lamp
                .lock()
                .expect("no handler panics with the lamp held")
                .on,
        )
    }
    // --8<-- [end:handlers]

    async fn set_lamp_brightness(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: Brightness,
    ) -> SetResult<CommonError<'_>> {
        self.lamp
            .lock()
            .expect("no handler panics with the lamp held")
            .brightness = value;
        Set
    }

    async fn get_lamp_brightness(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Brightness, CommonError<'_>> {
        Value(
            self.lamp
                .lock()
                .expect("no handler panics with the lamp held")
                .brightness,
        )
    }

    fn observe_state(&mut self) -> &mut api_impl::ObserveState {
        &mut self.observe
    }
}

impl wire_weaver_server::Backend for Hub {
    fn next_wake(&mut self, now: Instant) -> Option<Instant> {
        self.observe
            .next_wake(now.as_micros())
            .map(Instant::from_micros)
    }

    async fn poll(
        &mut self,
        out: &mut EventWriter<'_, impl MessageSink>,
        medium: (),
        now: Instant,
    ) {
        let mut buf = [0; 64];
        _ = self
            .poll_properties(out, medium, now.as_micros(), &mut buf)
            .await;
    }
}

crate::host_entries!(Hub, media_hub_api::HUB_FULL_GID);

mod api_impl {
    wire_weaver::ww_codegen!(
        media_hub_api :: Hub for super::Hub,
        server = true, no_alloc = false, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
        introspect = "no_docs",
    );
}

/// Serves the hub on the local socket at `socket` until `shutdown` completes.
///
/// # Errors
///
/// The socket can't be bound, or the server fails.
pub async fn serve(socket: &Path, shutdown: impl Future<Output = ()>) -> anyhow::Result<()> {
    let listener = listen(
        LocalSocketIncoming::new(ww_local_socket::listen(socket, true)?),
        PreambleFraming::new("media_hub 0.1.0", crate::MESSAGE_LEN_MAX),
        TokioClock::new(),
    );
    let link = ww_device::LinkConfig::new(
        media_hub_api::HUB_FULL_GID,
        media_hub_api::HUB_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let lamp = Arc::new(Mutex::new(LampState {
        on: false,
        brightness: Brightness::bounded(80),
    }));
    let make = move |_: &wire_weaver_server::Connection| Hub {
        lamp: lamp.clone(),
        observe: api_impl::ObserveState::new(Default::default()),
    };
    // --8<-- [start:trust]
    // the socket lets in only this user, and the box runs as this user: it may say whom it forwards for
    let server =
        Server::new(TokioClock::new()).trust_forwarders(|peer| matches!(peer, Peer::Unix { .. }));
    // --8<-- [end:trust]
    server.serve(link, listener, make, shutdown).await?;
    Ok(())
}
