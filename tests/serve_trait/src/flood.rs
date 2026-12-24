//! Reliable streams faster than their reader (SRV-115), a credit sink and a slow call beside them (SRV-116):
//! [Service] implements [Flood] and [LocalFlood], its items made as they are taken and ready at once, without end. [server::Server] serves it with `Pumps`,
//! [server::LocalServer] with `LocalPumps`; [client::Client] reads them through the generated client.

use futures_lite::{Stream, StreamExt, stream};
use serve_trait_feed_api::flood::{BlockNumber, BlockOwned, Flood, LocalFlood, Reading};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wire_weaver::CallContext;
use wire_weaver::call::{
    Error, ItemSource, ItemStream, LocalItemSource, LocalItemStream, item_stream,
    local_item_stream, next_item,
};
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::stream::{Cursor, Positioned, Run, Session};

/// The session of both streams: each position always has the same item, so any resume goes on in it.
pub const SESSION: u32 = 9;

/// Bytes of a block's data.
pub const BLOCK_DATA_LEN: usize = 2048;

/// How long the call `wait` takes.
pub const WAIT: Duration = Duration::from_secs(60);

/// Knows how far its streams were taken, across their resumes, and what was uploaded.
#[derive(Default)]
pub struct Service {
    uploaded: Mutex<Vec<u8>>,
    blocks_end: Arc<AtomicU64>,
    readings_end: Arc<AtomicU64>,
}

/// The block at `pos`.
pub fn block(pos: u64) -> BlockOwned {
    BlockOwned {
        number: BlockNumber(pos as u32),
        data: vec![pos as u8; BLOCK_DATA_LEN],
    }
}

/// The reading at `pos`: a number that has nothing to do with its neighbours, so a batch of them takes all its bytes.
pub fn reading(pos: u64) -> Reading {
    let mut number = pos.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    number ^= number >> 29;
    number = number.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    Reading {
        number: (number >> 32) as u32,
    }
}

/// The session from `cursor` or the start, then an item for each position on, `end` moved past each one taken.
fn endless<T: Send + 'static>(
    cursor: Option<Cursor>,
    end: &Arc<AtomicU64>,
    make: fn(u64) -> T,
) -> impl Stream<Item = Result<Positioned<T>, Error>> + Send + 'static {
    let from = cursor.map_or(0, |cursor| cursor.pos);
    let session = Session {
        resume_from: cursor.map(|cursor| cursor.pos),
        ..Session::new(SESSION, from)
    };
    let end = end.clone();
    let items = stream::iter(from..).map(move |pos| {
        end.fetch_max(pos + 1, Ordering::Relaxed);
        Ok(Positioned::Item {
            pos,
            units: 1,
            t: None,
            clock_epoch: None,
            run: Run::Live,
            value: make(pos),
        })
    });
    stream::once(Ok(Positioned::Session(session))).chain(items)
}

impl Service {
    /// The position after the last block taken so far.
    pub fn blocks_end(&self) -> u64 {
        self.blocks_end.load(Ordering::Relaxed)
    }

    /// The position after the last reading taken so far.
    pub fn readings_end(&self) -> u64 {
        self.readings_end.load(Ordering::Relaxed)
    }

    /// The bytes uploaded so far, in the order they came.
    pub fn uploaded(&self) -> Vec<u8> {
        self.uploaded.lock().expect("not poisoned").clone()
    }

    fn take(&self, chunk: &TailBytesOwned) {
        let mut uploaded = self.uploaded.lock().expect("not poisoned");
        uploaded.extend_from_slice(&chunk.0);
    }
}

impl Flood for Service {
    async fn blocks(&self, _cx: &CallContext) -> Result<ItemStream<Positioned<BlockOwned>>, Error> {
        Ok(item_stream(endless(None, &self.blocks_end, block)))
    }

    async fn blocks_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<BlockOwned>>, Error> {
        Ok(item_stream(endless(Some(cursor), &self.blocks_end, block)))
    }

    async fn readings(&self, _cx: &CallContext) -> Result<ItemStream<Positioned<Reading>>, Error> {
        Ok(item_stream(endless(None, &self.readings_end, reading)))
    }

    async fn readings_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Reading>>, Error> {
        Ok(item_stream(endless(
            Some(cursor),
            &self.readings_end,
            reading,
        )))
    }

    async fn ping(&self, _cx: &CallContext) -> Result<(), Error> {
        Ok(())
    }

    async fn wait(&self, _cx: &CallContext) -> Result<(), Error> {
        tokio::time::sleep(WAIT).await;
        Ok(())
    }

    async fn upload(
        &self,
        _cx: &CallContext,
        mut items: ItemSource<TailBytesOwned>,
    ) -> Result<(), Error> {
        while let Some(chunk) = next_item(&mut items).await {
            self.take(&chunk);
        }
        Ok(())
    }
}

impl LocalFlood for Service {
    async fn blocks(
        &self,
        _cx: &CallContext,
    ) -> Result<LocalItemStream<Positioned<BlockOwned>>, Error> {
        Ok(local_item_stream(endless(None, &self.blocks_end, block)))
    }

    async fn blocks_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<LocalItemStream<Positioned<BlockOwned>>, Error> {
        Ok(local_item_stream(endless(
            Some(cursor),
            &self.blocks_end,
            block,
        )))
    }

    async fn readings(
        &self,
        _cx: &CallContext,
    ) -> Result<LocalItemStream<Positioned<Reading>>, Error> {
        Ok(local_item_stream(endless(
            None,
            &self.readings_end,
            reading,
        )))
    }

    async fn readings_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<LocalItemStream<Positioned<Reading>>, Error> {
        Ok(local_item_stream(endless(
            Some(cursor),
            &self.readings_end,
            reading,
        )))
    }

    async fn ping(&self, _cx: &CallContext) -> Result<(), Error> {
        Ok(())
    }

    async fn wait(&self, _cx: &CallContext) -> Result<(), Error> {
        tokio::time::sleep(WAIT).await;
        Ok(())
    }

    async fn upload(
        &self,
        _cx: &CallContext,
        mut items: LocalItemSource<TailBytesOwned>,
    ) -> Result<(), Error> {
        while let Some(chunk) = next_item(&mut items).await {
            self.take(&chunk);
        }
        Ok(())
    }
}

/// The servers of both forms: every handler generated.
pub mod server {
    use super::Service;
    use std::sync::Arc;
    use wire_weaver_server::{
        Backend, Connection, LocalConnection, LocalPumps, Pumps, Serves, ServesSinks,
    };

    /// The longest message, the in-process listener's.
    pub const MESSAGE_LEN: usize = 4096;

    /// One connection's server, its streams `Send`.
    pub struct Server {
        service: Arc<Service>,
        pumps: Pumps,
    }

    impl Server {
        /// The server of `connection`, forwarding to `service`.
        pub fn new(service: Arc<Service>, connection: &Connection) -> Self {
            Server {
                service,
                pumps: connection.pumps.clone(),
            }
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

    impl ServesSinks for Server {
        type Handle = Arc<Service>;

        fn service_handle(&self) -> Arc<Service> {
            self.service.clone()
        }
    }

    impl Backend for Server {}

    /// One connection's server on one thread, its streams not `Send`.
    pub struct LocalServer {
        service: Arc<Service>,
        pumps: LocalPumps,
    }

    impl LocalServer {
        /// The server of `connection`, forwarding to `service`.
        pub fn new(service: Arc<Service>, connection: &LocalConnection) -> Self {
            LocalServer {
                service,
                pumps: connection.pumps.clone(),
            }
        }
    }

    impl Serves for LocalServer {
        type Service = Service;
        type Pumps = LocalPumps;

        fn service(&self) -> &Service {
            &self.service
        }

        fn pumps(&self) -> &LocalPumps {
            &self.pumps
        }
    }

    impl ServesSinks for LocalServer {
        type Handle = Arc<Service>;

        fn service_handle(&self) -> Arc<Service> {
            self.service.clone()
        }
    }

    impl Backend for LocalServer {}

    /// What a client checks in link setup.
    pub fn link_config() -> ww_device::LinkConfig<'static> {
        ww_device::LinkConfig::new(
            serve_trait_feed_api::flood::FLOOD_API_FULL_GID,
            serve_trait_feed_api::flood::FLOOD_API_WIRE_VERSION,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        )
    }

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            serve_trait_feed_api :: flood :: FloodApi for super::Server,
            server = true,
            serve_trait = "serve_trait_feed_api::flood::Flood",
        );
    }

    mod local_api_impl {
        wire_weaver::ww_codegen!(
            serve_trait_feed_api :: flood :: FloodApi for super::LocalServer,
            server = true,
            serve_trait = "serve_trait_feed_api::flood::LocalFlood",
        );
    }
}

/// The generated client.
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
            serve_trait_feed_api :: flood :: FloodApi for super::Client,
            client = "std_client",
        );
    }
}
