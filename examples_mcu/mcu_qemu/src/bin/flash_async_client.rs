//! Flash of the async client for firmware (CLT-14). Built only, never run: the line and the clock are opaque, so
//! nothing of the client is dropped. `fw_budget --client` (`just client-budget`) compares its features:
//!
//! - none: a loop that only calls, and a task that fetches an image as `examples/boot_loader` does, over packets;
//! - `client-none`: an image without a client, what the runtime and a panic take;
//! - `client-served`: a board that serves `boot_api`;
//! - `client-server`: the same board with the client as a peer in its server;
//! - `client-calls8`, `client-calls16`: every method of an API in place of the image, also with `client-server`: for
//!   the flash of one more, and of the client without its calls;
//! - `client-routes`: another API with one call, and with one of `client-stream`, `client-reliable`, `client-observe`
//!   and `client-sink` a task that has that open too (CLT-127, CLT-128, CLT-129).
#![no_main]
#![no_std]

#[path = "../quiet_panic.rs"]
mod quiet_panic;

use cortex_m_rt::entry;

#[cfg(not(feature = "client-none"))]
mod line {
    use core::future::{Future, poll_fn};
    use core::hint::black_box;
    use core::pin::pin;
    use core::task::{Context, Poll, Waker};
    use ww_device::{Clock, Instant, PacketSink, PacketSource};
    use ww_link::UsbFraming;

    pub const PACKET_LEN: usize = 64;

    /// A driver the compiler can't see through.
    pub struct Driver;

    impl PacketSink for Driver {
        type Error = ();
        type Framing = UsbFraming;
        type Key = ();

        fn switch_to(&mut self, (): ()) {}

        async fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
            black_box(packet);
            opaque().await;
            black_box(Ok(()))
        }
    }

    impl PacketSource for Driver {
        type Error = ();
        type Framing = UsbFraming;
        type Key = ();

        fn max_packet_len(&self) -> usize {
            PACKET_LEN
        }

        async fn read_packet(&mut self, buf: &mut [u8]) -> Result<(usize, ()), ()> {
            black_box(buf);
            opaque().await;
            black_box(Ok((0, ())))
        }

        async fn wait_connected(&mut self) {
            opaque().await
        }
    }

    impl Clock for Driver {
        fn now(&self) -> Instant {
            Instant::from_micros(black_box(0))
        }

        async fn wait_until(&self, at: Instant) {
            black_box(at);
            opaque().await
        }
    }

    async fn opaque() {
        poll_fn(|cx| {
            black_box(cx);
            black_box(Poll::Ready(()))
        })
        .await
    }

    #[cfg(not(feature = "client-served"))]
    pub fn token() -> u64 {
        black_box(1)
    }

    /// An executor of one task.
    #[inline(never)]
    pub fn poll(task: impl Future) {
        let mut task = pin!(task);
        let mut cx = Context::from_waker(Waker::noop());
        while black_box(true) {
            if task.as_mut().poll(&mut cx).is_ready() {
                return;
            }
        }
    }
}

/// A board that serves `boot_api`, as the main board of `qemu-client` does.
#[cfg(any(feature = "client-served", feature = "client-server"))]
mod board {
    use super::line::{Driver, PACKET_LEN};
    use boot_api::{CHUNK_LEN_MAX, Chunk, ImageCrc, ImageInfo, ReadError};
    use static_cell::ConstStaticCell;
    use wire_weaver::prelude::*;
    use wire_weaver::{CallContext, EventQueue, NoopRawMutex, WireWeaverAsyncApiBackend};
    use ww_device::{FramedRx, FramedTx, LinkConfig, RxBuffer, Server};
    use ww_si::Bytes;

    const MESSAGE_LEN: usize = 256;
    static IMAGE: [u8; 1024] = [0xA5; 1024];

    pub struct Board;

    impl Board {
        async fn info(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<ImageInfo<'_>> {
            Ready(ImageInfo {
                version: MaxLen::new_unchecked("1.2.0"),
                size: Bytes::new(IMAGE.len() as u32),
                crc: ImageCrc(0x1234_5678),
            })
        }

        async fn read(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
            offset: Bytes<u32>,
            len: Bytes<u32>,
        ) -> RpcResult<Result<Chunk<'_>, wire_weaver::Error<'_, ReadError>>> {
            let rest = IMAGE.get(offset.get() as usize..).unwrap_or(&[]);
            let len = rest.len().min(len.get() as usize).min(CHUNK_LEN_MAX);
            if len == 0 {
                return Ready(Err(ReadError::OutOfRange.into()));
            }
            Ready(Ok(Chunk {
                data: MaxLen::new_unchecked(RefVec::new_bytes(&rest[..len])),
            }))
        }
    }

    mod api_impl {
        wire_weaver::ww_codegen!(
            boot_api :: Images for super::Board,
            server = true, no_alloc = true, use_async = true,
            method_model = "_=immediate",
            introspect = "no_docs",
        );
    }

    impl WireWeaverAsyncApiBackend for Board {
        type Medium = ();
        type Lock = NoopRawMutex;

        async fn process_bytes<'a>(
            &mut self,
            origin: &CallContext,
            out: &mut EventQueue<'_, Self::Lock>,
            medium: (),
            data: &[u8],
            scratch: &'a mut [u8],
        ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
            self.process_request_from(origin, data, scratch, out, medium)
                .await
        }

        fn version(&self) -> FullVersion<'_> {
            boot_api::IMAGES_FULL_GID
        }
    }

    pub type Framed =
        Server<'static, FramedTx<'static, Driver>, FramedRx<'static, Driver>, Driver, ()>;

    pub fn server() -> Framed {
        static TX_FRAME: ConstStaticCell<[u8; PACKET_LEN]> = ConstStaticCell::new([0; PACKET_LEN]);
        static RX: ConstStaticCell<RxBuffer<PACKET_LEN, MESSAGE_LEN>> =
            ConstStaticCell::new(RxBuffer::new());
        static SCRATCH: ConstStaticCell<[u8; MESSAGE_LEN]> = ConstStaticCell::new([0; MESSAGE_LEN]);
        static EVENTS: ConstStaticCell<[u8; MESSAGE_LEN]> = ConstStaticCell::new([0; MESSAGE_LEN]);
        let config = LinkConfig::new(
            boot_api::IMAGES_FULL_GID,
            boot_api::IMAGES_WIRE_VERSION,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        );
        Server::new(
            config,
            FramedTx::new(Driver, TX_FRAME.take()),
            FramedRx::new(Driver, RX.take().assembly_buf(PACKET_LEN)),
            Driver,
            SCRATCH.take(),
            EVENTS.take(),
        )
    }
}

/// The client that fetches an image.
#[cfg(not(any(
    feature = "client-none",
    feature = "client-served",
    feature = "client-calls8",
    feature = "client-calls16",
    feature = "client-routes"
)))]
mod calling {
    use super::line::{Driver, token};
    use core::hint::black_box;
    use ww_device::client::{CallError, Peer, PeerLink};
    use ww_si::Bytes;

    mod client {
        wire_weaver::ww_codegen!(
            boot_api :: Images for MainMcu,
            client = "embedded", use_async = true,
        );
    }
    use client::MainMcu;
    #[cfg_attr(
        feature = "client-server",
        expect(unused_imports, reason = "the server has its own buffers")
    )]
    pub use client::SLOT_LEN;

    static MAIN: Peer<4, { client::SLOT_LEN }, Driver> = Peer::with_clock(Driver);

    pub fn link() -> PeerLink<'static, (), 4> {
        MAIN.on_line(client::link_config(token))
    }

    /// The task that calls.
    pub async fn task() {
        let main = MainMcu::new(&MAIN);
        main.connected().await;
        let Ok(info) = main.info().call().await else {
            return;
        };
        let Ok(size) = info.get().map(|info| info.size) else {
            return;
        };
        drop(info);
        let mut at = Bytes::new(0u32);
        while at < size {
            match main.read(at, Bytes::new(128)).call().await {
                Ok(chunk) => {
                    let Ok(chunk) = chunk.get() else { return };
                    black_box(chunk.data.as_slice());
                    at = Bytes::new(at.get() + chunk.data.len() as u32);
                }
                Err(CallError::Timeout) => {}
                Err(_) => return,
            }
        }
    }
}

/// A client that calls each of the named methods.
#[cfg(any(feature = "client-calls8", feature = "client-calls16"))]
macro_rules! call_all {
    ($api:ident: $($method:ident)*) => {
        mod calling {
            use super::line::{Driver, token};
            use ww_device::client::{Peer, PeerLink};

            mod client {
                wire_weaver::ww_codegen!(
                    flash_budget_api :: $api for Board,
                    client = "embedded", use_async = true, slot_len = 128,
                );
            }
            #[cfg_attr(
                feature = "client-server",
                expect(unused_imports, reason = "the server has its own buffers")
            )]
            pub use client::SLOT_LEN;

            static BOARD: Peer<4, { client::SLOT_LEN }, Driver> = Peer::with_clock(Driver);

            pub fn link() -> PeerLink<'static, (), 4> {
                BOARD.on_line(client::link_config(token))
            }

            /// The task that calls.
            pub async fn task() {
                let board = client::Board::new(&BOARD);
                $(core::hint::black_box(board.$method().call().await.is_ok());)*
            }
        }
    };
}
#[cfg(feature = "client-calls8")]
call_all!(Calls8: x0 x1 x2 x3 x4 x5 x6 x7);
#[cfg(feature = "client-calls16")]
call_all!(Calls16: x0 x1 x2 x3 x4 x5 x6 x7 x8 x9 x10 x11 x12 x13 x14 x15);

/// A client of a board with streams, observed properties and sinks. Only what the features name is in the image.
#[cfg(feature = "client-routes")]
mod calling {
    use super::line::{Driver, token};
    use client_routes_api::Reading;
    use core::hint::black_box;
    use ww_device::client::Peer;
    #[cfg(not(feature = "client-route"))]
    use ww_device::client::PeerLink;
    #[cfg(feature = "client-route")]
    use ww_device::client::{PeerLink, Route, Routes};

    mod client {
        wire_weaver::ww_codegen!(
            client_routes_api :: Routes for Thermo,
            client = "embedded", use_async = true, slot_len = 128,
        );
    }
    pub use client::SLOT_LEN;
    #[cfg(all(feature = "client-route", not(feature = "client-observe")))]
    use client::request;

    static THERMO: Peer<4, { client::SLOT_LEN }, Driver> = Peer::with_clock(Driver);

    #[cfg(not(feature = "client-route"))]
    pub fn link() -> PeerLink<'static, (), 4> {
        THERMO.on_line(client::link_config(token))
    }

    #[cfg(feature = "client-route")]
    pub fn link() -> PeerLink<'static, (), 4, Routes<'static>> {
        THERMO
            .on_line(client::link_config(token))
            .with_routes(&ROUTES)
    }

    #[cfg(feature = "client-stream")]
    static ROUTE: ww_device::client::Stream<request::readings::Open, 256> =
        ww_device::client::Stream::new();
    #[cfg(feature = "client-reliable")]
    static ROUTE: ww_device::client::Stream<request::samples::Open, 256> =
        ww_device::client::Stream::new();
    #[cfg(feature = "client-observe")]
    static ROUTE: ww_device::client::Observed<i32> = ww_device::client::Observed::new();
    #[cfg(feature = "client-sink")]
    static ROUTE: ww_device::client::SinkFrom<
        request::image::Sink,
        fn(u64, &mut [u8]) -> usize,
        64,
    > = ww_device::client::SinkFrom::new(read_flash);
    #[cfg(feature = "client-route")]
    static ROUTES: [&dyn Route; 1] = [&ROUTE];

    #[cfg(feature = "client-sink")]
    fn read_flash(at: u64, out: &mut [u8]) -> usize {
        black_box((at, out)).1.len()
    }

    /// The task that calls, and follows its route.
    pub async fn task() {
        let thermo = client::Thermo::new(&THERMO);
        thermo.connected().await;
        black_box(thermo.echo(Reading::new(1)).call().await.is_ok());
        #[cfg(feature = "client-stream")]
        if let Ok(mut readings) = thermo.readings(&ROUTE, ww_si::Millis::new(10)) {
            while let Ok(reading) = readings.next().await {
                black_box(reading);
            }
        }
        #[cfg(feature = "client-reliable")]
        if let Ok(mut samples) = thermo.samples(&ROUTE, ww_si::Millis::new(10)) {
            while let Ok(sample) = samples.next().await {
                black_box(sample.nth);
            }
        }
        #[cfg(feature = "client-observe")]
        {
            use ww_client_server::observe::ObserveMode;
            let mode = ObserveMode::OnChange {
                min: ww_si::Micros::new(wire_weaver::shrink_wrap::nib32::UNib32(1000)),
            };
            if let Ok(mut position) = thermo.axis().observe_position(&ROUTE, mode) {
                while let Ok(position) = position.changed().await {
                    black_box(position);
                }
            }
        }
        #[cfg(feature = "client-sink")]
        if let Ok(mut image) = thermo.image_from(&ROUTE) {
            black_box(image.send_until(black_box(1000)).await.is_ok());
        }
    }
}

#[cfg(feature = "client-none")]
fn run() {}

/// A board that only calls.
#[cfg(not(any(
    feature = "client-none",
    feature = "client-served",
    feature = "client-server"
)))]
fn run() {
    use line::{Driver, PACKET_LEN};
    use static_cell::ConstStaticCell;
    use ww_device::client::{Client, LINK_MESSAGE_LEN_MAX};
    use ww_device::{FramedRx, FramedTx, RxBuffer};

    static TX_FRAME: ConstStaticCell<[u8; PACKET_LEN]> = ConstStaticCell::new([0; PACKET_LEN]);
    static RX: ConstStaticCell<RxBuffer<PACKET_LEN, { calling::SLOT_LEN }>> =
        ConstStaticCell::new(RxBuffer::new());
    static SCRATCH: ConstStaticCell<[u8; LINK_MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; LINK_MESSAGE_LEN_MAX]);
    let mut client = Client::new(
        FramedTx::new(Driver, TX_FRAME.take()),
        FramedRx::new(Driver, RX.take().assembly_buf(PACKET_LEN)),
        Driver,
        SCRATCH.take(),
        [calling::link()],
    );
    line::poll(client.run());
    line::poll(calling::task());
}

/// A board that serves.
#[cfg(any(feature = "client-served", feature = "client-server"))]
fn run() {
    let server = board::server();
    #[cfg(feature = "client-server")]
    let server = server.with_peers([calling::link()]);
    let mut server = server;
    line::poll(async {
        loop {
            let ready = server.wait().await;
            server.handle(ready, &mut board::Board).await;
        }
    });
    #[cfg(feature = "client-server")]
    line::poll(calling::task());
}

#[entry]
fn main() -> ! {
    run();
    loop {
        core::hint::black_box(());
    }
}
