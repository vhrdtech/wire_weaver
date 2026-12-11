//! The media box: its own volume and input, the hub slot and the app slots, forwarded to their backends.

use std::path::PathBuf;
use std::sync::Arc;

use media_box_api::{InputNumber, Volume};
use tokio::sync::watch;
use wire_weaver::authorize::{Authorize, Denied, Resource, from_fn};
use wire_weaver::prelude::*;
use wire_weaver::ww_api::mount::{MountNameOwned, MountPresenceOwned};
use wire_weaver::{CallContext, EventWriter, MessageSink};
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_server::mount::{Forwarder, LocalSocket, MountEvent, MountOptions, Mounts};
use wire_weaver_server::{Connection, Listener, Server};
use ww_client_server::ResourceIndex;
use ww_client_server::mount::{MountAnswer, MountRequest};
use ww_device::Instant;
use ww_self::{ApiBundleOwned, Effects};

/// What the box serves its slots from: the hub's socket, and each app's name and socket.
#[derive(Clone, Debug, Default)]
pub struct BoxConfig {
    /// The hub's local socket.
    pub hub: Option<PathBuf>,
    /// The apps, by name, in slot order.
    pub apps: Vec<(String, PathBuf)>,
}

/// The box's own settings, shared by every connection.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// Sound volume.
    pub volume: Volume,
    /// The input on screen.
    pub input: InputNumber,
}

// --8<-- [start:state]
/// The backend of one client connection to the box.
pub struct MediaBox {
    /// The box's mount table, shared by every connection.
    mounts: Mounts<LocalSocket>,
    /// This connection's own links to the backends.
    forwarder: Forwarder<LocalSocket, TokioClock>,
    /// The names of the apps, by slot index.
    apps: Arc<[MountNameOwned]>,
    settings: watch::Sender<Settings>,
    /// Tells this connection what another one changed.
    settings_seen: watch::Receiver<Settings>,
    settings_changed: bool,
    observe: api_impl::ObserveState,
}
// --8<-- [end:state]

impl MediaBox {
    // --8<-- [start:hub]
    async fn get_hub_presence(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<MountPresenceOwned, CommonError<'_>> {
        Value(self.mounts.presence(&api_impl::HUB_API_PATH))
    }

    async fn hub_request(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        request: MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        self.forwarder.forward(cx.call(), &request)
    }
    // --8<-- [end:hub]

    // --8<-- [start:apps]
    fn valid_indices_root_apps(&mut self) -> ValidIndices<'_> {
        ValidIndices::Range(UNib32(0)..UNib32(self.apps.len() as u32))
    }

    async fn get_apps_presence(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<MountPresenceOwned, CommonError<'_>> {
        Value(self.mounts.presence(&api_impl::apps_api_path(index_chain)))
    }

    async fn apps_request(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        _index_chain: [ResourceIndex; 1],
        request: MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        self.forwarder.forward(cx.call(), &request)
    }

    async fn apps_index_of(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        key: MountNameOwned,
    ) -> RpcResult<Option<UNib32>> {
        let index = self.apps.iter().position(|name| *name == key);
        Ready(index.map(|i| UNib32(i as u32)))
    }

    async fn get_apps_key(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<MountNameOwned, CommonError<'_>> {
        match self.apps.get(index_chain[0].get().0 as usize) {
            Some(name) => Value(name.clone()),
            None => GetError(CommonError::Unsupported),
        }
    }
    // --8<-- [end:apps]

    async fn set_volume(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: Volume,
    ) -> SetResult<CommonError<'_>> {
        self.settings.send_modify(|s| s.volume = value);
        self.settings_seen.mark_unchanged();
        Set
    }

    async fn get_volume(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Volume, CommonError<'_>> {
        Value(self.settings.borrow().volume)
    }

    async fn set_input(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: InputNumber,
    ) -> SetResult<CommonError<'_>> {
        self.settings.send_modify(|s| s.input = value);
        self.settings_seen.mark_unchanged();
        Set
    }

    async fn get_input(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<InputNumber, CommonError<'_>> {
        Value(self.settings.borrow().input)
    }

    fn observe_state(&mut self) -> &mut api_impl::ObserveState {
        &mut self.observe
    }
}

crate::host_entries!(MediaBox, media_box_api::MEDIA_BOX_FULL_GID);

/// Room for one trait level's `PropertyUpdate`, for `poll_properties`.
const POLL_BUF_LEN: usize = 256;

// --8<-- [start:backend]
impl wire_weaver_server::Backend for MediaBox {
    async fn wait(&mut self) {
        tokio::select! {
            () = self.forwarder.wait() => {}
            Ok(()) = self.settings_seen.changed() => self.settings_changed = true,
        }
    }

    fn next_wake(&mut self, now: Instant) -> Option<Instant> {
        // the forwarder's own timers, and the box's observed properties
        let observe = self
            .observe
            .next_wake(now.as_micros())
            .map(Instant::from_micros);
        match (self.forwarder.next_wake(), observe) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    async fn poll(
        &mut self,
        out: &mut EventWriter<'_, impl MessageSink>,
        medium: (),
        now: Instant,
    ) {
        if std::mem::take(&mut self.settings_changed) {
            self.mark_changed_volume();
            self.mark_changed_input();
        }
        for change in self.forwarder.poll(out).await {
            let MountEvent::Presence { api_path } = change else {
                continue;
            };
            match api_path.as_slice() {
                p if p == api_impl::HUB_API_PATH => self.mark_changed_hub_presence(),
                [_apps, index, _api] => self.mark_changed_apps_presence([*index]),
                _ => {}
            }
        }
        // send what the marks above made due
        let mut buf = [0; POLL_BUF_LEN];
        _ = self
            .poll_properties(out, medium, now.as_micros(), &mut buf)
            .await;
    }

    fn cancel(&mut self, seq: u32) {
        self.forwarder.cancel(seq);
    }

    async fn end(&mut self) {
        self.forwarder.end().await;
    }
}
// --8<-- [end:backend]

mod api_impl {
    wire_weaver::ww_codegen!(
        media_box_api :: MediaBox for super::MediaBox,
        server = true, no_alloc = false, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
        introspect = "no_docs"
    );
}

/// Serves the box on `listener` with the slots of `config`, until `shutdown` completes.
///
/// # Errors
///
/// The server fails.
pub async fn serve<L: Listener>(
    config: BoxConfig,
    listener: L,
    shutdown: impl Future<Output = ()>,
) -> anyhow::Result<()>
where
    L::Error: std::error::Error + Send + Sync + 'static,
{
    // --8<-- [start:table]
    let clock = TokioClock::new();
    let own = ww_self::compressed::bundle_bytes(&api_impl::WW_SELF_BYTES)?;
    let own = Arc::new(ApiBundleOwned::from_ww_bytes_owned(&own)?);
    let mounts = Mounts::<LocalSocket>::new(own.clone());
    if let Some(socket) = &config.hub {
        mounts.mount(
            &api_impl::HUB_API_PATH,
            LocalSocket::new(socket),
            MountOptions::default(),
        );
    }
    for (i, (_, socket)) in config.apps.iter().enumerate() {
        let index = [ResourceIndex::new(UNib32(i as u32))];
        mounts.mount(
            &api_impl::apps_api_path(index),
            LocalSocket::new(socket),
            MountOptions::default(),
        );
    }
    let table = mounts.clone();
    tokio::spawn(async move { table.run(clock).await });
    // --8<-- [end:table]

    let apps: Arc<[MountNameOwned]> = config
        .apps
        .iter()
        .map(|(name, _)| MountNameOwned(MaxLen::new(name.clone()).expect("app names fit 64 bytes")))
        .collect();
    let (settings, settings_seen) = watch::channel(Settings {
        volume: Volume::bounded(30),
        input: InputNumber::bounded(1),
    });
    let link = ww_device::LinkConfig::new(
        media_box_api::MEDIA_BOX_FULL_GID,
        media_box_api::MEDIA_BOX_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    // --8<-- [start:connection]
    let routes = mounts.routes();
    let make = move |connection: &Connection| MediaBox {
        mounts: mounts.clone(),
        forwarder: Forwarder::new(&mounts, connection, clock),
        apps: apps.clone(),
        settings: settings.clone(),
        settings_seen: settings_seen.clone(),
        settings_changed: false,
        observe: api_impl::ObserveState::new(Default::default()),
    };
    Server::new(clock)
        .mounts(routes)
        .authorize(policy(), Some(own))
        .serve(link, listener, make, shutdown)
        .await?;
    // --8<-- [end:connection]
    Ok(())
}

// --8<-- [start:policy]
/// Who may do what through the box: nothing destructive, also in the slots, judged by the effects their backends
/// declare.
fn policy() -> impl Authorize + Send + Sync + 'static {
    from_fn(|_cx: &CallContext, resource: &Resource<'_>| {
        if resource.effects().contains(Effects::DESTRUCTIVE) {
            return Err(Denied::new());
        }
        Ok(())
    })
}
// --8<-- [end:policy]
