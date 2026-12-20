//! The console example ([console_api]): a simulated device whose shell output goes out as a compressed counted
//! stream, and its host side.
//!
//! [Device] keeps the `output` stream's state as a [Compressed] around an LZ4 [Encoder], set up in place by
//! [output_stream] the way a firmware does it, and serves the API in this process with [serve]. [Console] is the
//! host side. The example `console_ratio` opens the stream compressed and raw and prints what each took on the link.

mod shell;

use std::future::Future;
use std::mem::MaybeUninit;
use std::pin::pin;

use console_api::{ChunkLen, Command};
use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::prelude::*;
use wire_weaver::ww_version::FullVersion;
use wire_weaver_client::in_process::{DeviceRx, DeviceTx, TokioClock};
use wire_weaver_client::{ClientConfig, Commander, WwClient};
use ww_device::{LinkEvent, SessionEvent};
use ww_si::Fixed;
use ww_si::prefix::One;
use ww_si::units::Byte;
use ww_stream::codec::{Compressed, CountedState};

pub use shell::{dmesg, top};

/// Longest message either side sends: an event of the longest chunk, raw or compressed, with its head.
pub const MAX_MESSAGE_LEN: usize = 1024;

// --8<-- [start:state]
/// Hash table entries of the encoder: 4096 of 2 bytes, 8 KiB.
const HASH: usize = 4096;
/// Bytes of the encoder's buffer: the history and the chunk being compressed.
const BUF: usize = 12 * 1024;
/// History kept when the buffer slides, so a chunk is at most `BUF - KEEP` bytes.
const KEEP: usize = 4 * 1024;

/// LZ4 with the chunks before as history: 20 KiB of RAM.
pub type Encoder = ww_lz4::Encoder<HASH, BUF>;
/// The state of the `output` stream: positions and sessions, and the encoder.
pub type OutputStream = Compressed<Encoder>;

/// Sets up the state of the `output` stream in `slot`, in place: a `StaticCell`'s `uninit()` on a firmware. Built
/// by value it would pass its 20 KiB through the stack.
pub fn output_stream(slot: &'static mut MaybeUninit<OutputStream>) -> &'static mut OutputStream {
    Compressed::init(slot, |c| Encoder::init(c, KEEP))
}
// --8<-- [end:state]

/// Bytes of one chunk after reset: what a UART's receive buffer of 512 bytes hands over.
const CHUNK_AT_RESET: u16 = 512;

/// The simulated console: the server state the generated code dispatches to.
pub struct Device {
    output: &'static mut OutputStream,
    chunk: ChunkLen,
    sessions: u32,
}

impl Device {
    /// A console whose `output` stream keeps its state in `output` (see [output_stream]).
    pub fn new(output: &'static mut OutputStream) -> Self {
        Device {
            output,
            chunk: ChunkLen::bounded(CHUNK_AT_RESET),
            sessions: 0,
        }
    }

    async fn output(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        Ready(())
    }

    async fn close_output(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

    // --8<-- [start:stream_fn]
    async fn stream_output(&mut self) -> &mut OutputStream {
        self.output
    }
    // --8<-- [end:stream_fn]

    fn new_stream_session(&mut self) -> u32 {
        self.sessions = self.sessions.wrapping_add(1);
        self.sessions
    }

    // --8<-- [start:run]
    async fn run(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        command: Command,
    ) -> RpcResult<Fixed<Byte, One, u32>> {
        let text = match command {
            Command::Dmesg => dmesg(),
            Command::Top { frames } => top(frames.get()),
            Command::Unknown(_) => String::new(),
        };
        let ser = api_impl::stream_data_ser();
        for chunk in text.as_bytes().chunks(usize::from(self.chunk.get())) {
            // the producer is the same as for a plain counted stream: the state compresses the chunk; one the
            // link refuses is counted as lost, so the error needs no handling
            _ = ser
                .output_send(self.output, chunk, chunk.len() as u64, None, cx)
                .await;
        }
        Ready(Fixed::new(text.len() as u32))
    }
    // --8<-- [end:run]

    async fn get_chunk(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<ChunkLen, CommonError<'_>> {
        GetResult::Value(self.chunk)
    }

    async fn set_chunk(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: ChunkLen,
    ) -> SetResult<CommonError<'_>> {
        self.chunk = value;
        SetResult::Set
    }
}

mod api_impl {
    wire_weaver::ww_codegen!(
        console_api :: Console for super::Device,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
    );
}

impl WireWeaverAsyncApiBackend for Device {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        console_api::CONSOLE_FULL_GID
    }
}

/// Serves `device` under the path `tx` and `rx` were registered at ([wire_weaver_client::in_process::device])
/// until `stop` resolves. `ww_device` futures are not `Send`: run this on a current-thread runtime or in a
/// `LocalSet`.
pub async fn serve(mut device: Device, tx: DeviceTx, rx: DeviceRx, stop: impl Future<Output = ()>) {
    let mut stop = pin!(stop);
    let mut scratch = [0u8; MAX_MESSAGE_LEN];
    let mut event_scratch = [0u8; MAX_MESSAGE_LEN];
    let config = ww_device::LinkConfig::new(
        console_api::CONSOLE_FULL_GID,
        console_api::CONSOLE_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let mut server = ww_device::Server::new(
        config,
        tx,
        rx,
        TokioClock::new(),
        &mut scratch,
        &mut event_scratch,
    );
    loop {
        tokio::select! {
            ready = server.wait() => {
                if let Some(SessionEvent { event: LinkEvent::Down(_), .. }) =
                    server.handle(ready, &mut device).await
                {
                    // nothing more to send until a host opens the stream again
                    device.output.detach();
                }
            }
            () = &mut stop => break,
        }
    }
}

/// The host side: the calls `ww_codegen!` generates for [console_api::Console] live on it.
pub struct Console {
    cmd: Commander,
}

impl WwClient for Console {
    fn default_config() -> ClientConfig {
        ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        console_api :: Console for super::Console,
        client = "std_client",
    );
}
