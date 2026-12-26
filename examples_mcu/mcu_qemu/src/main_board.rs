//! The main board of `qemu-client`: a server of `boot_api`, whose packets are kept, so that the client runs again
//! without it and only the client is counted.

use core::cell::{Cell, RefCell};
use core::time::Duration;

use boot_api::{CHUNK_LEN_MAX, Chunk, ImageCrc, ImageInfo, ReadError};
use static_cell::ConstStaticCell;
use wire_weaver::WireWeaverApiBackend;
use wire_weaver::prelude::*;
use ww_device::blocking::{PacketSink, Server};
use ww_device::client::blocking::{Clock, PacketSource};
use ww_device::{Instant, LinkConfig, RxBuffer};
use ww_link::UsbFraming;
use ww_si::Bytes;

const PACKET_LEN: usize = 64;
const MESSAGE_LEN: usize = 256;
/// Packets the main board sends in one run.
const PACKETS_MAX: usize = 32;

/// The image it hands out.
pub static IMAGE: [u8; 1024] = [0xA5; 1024];
/// Its CRC, which nobody checks here.
pub const CRC: ImageCrc = ImageCrc(0x1234_5678);

pub struct MainBoard;

impl MainBoard {
    fn info(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<ImageInfo<'_>> {
        Ready(ImageInfo {
            version: MaxLen::new_unchecked("1.2.0"),
            size: Bytes::new(IMAGE.len() as u32),
            crc: CRC,
        })
    }

    fn read(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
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
        boot_api :: Images for super::MainBoard,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        introspect = "no_docs",
    );
}

impl WireWeaverApiBackend for MainBoard {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::BlockingEventQueue<'_>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
        self.process_request_from(origin, data, scratch, out, medium)
    }

    fn version(&self) -> FullVersion<'_> {
        boot_api::IMAGES_FULL_GID
    }
}

/// A packet, and how many the client had sent before it.
#[derive(Clone, Copy)]
struct Packet {
    after: usize,
    len: usize,
    buf: [u8; PACKET_LEN],
}

/// What the main board sent.
pub struct Tape {
    packets: [Packet; PACKETS_MAX],
    len: usize,
    /// Packets of the client so far.
    written: usize,
}

/// The main board's side of the line.
struct Recorder(&'static RefCell<Tape>);

impl PacketSink for Recorder {
    type Error = ();
    type Framing = UsbFraming;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
        let mut tape = self.0.borrow_mut();
        let (at, after) = (tape.len, tape.written);
        let slot = tape.packets.get_mut(at).ok_or(())?;
        slot.buf
            .get_mut(..packet.len())
            .ok_or(())?
            .copy_from_slice(packet);
        (slot.len, slot.after) = (packet.len(), after);
        tape.len += 1;
        Ok(())
    }
}

impl ww_device::blocking::LimitWait for Recorder {
    /// Nothing to limit: a packet is copied to memory.
    fn limit_wait(&mut self, _until: Option<ww_device::Instant>) {}

    fn now(&self) -> Option<ww_device::Instant> {
        None
    }
}

/// The client's line and clock: the main board itself in the first run, its packets of that run in the others.
pub struct Line {
    server: RefCell<Server<'static, Recorder>>,
    tape: &'static RefCell<Tape>,
    now: Cell<Instant>,
    read: Cell<usize>,
    is_live: Cell<bool>,
}

impl Line {
    pub fn new() -> Self {
        static TX_FRAME: ConstStaticCell<[u8; PACKET_LEN]> = ConstStaticCell::new([0; PACKET_LEN]);
        static RX: ConstStaticCell<RxBuffer<PACKET_LEN, MESSAGE_LEN>> =
            ConstStaticCell::new(RxBuffer::new());
        static SCRATCH: ConstStaticCell<[u8; MESSAGE_LEN]> = ConstStaticCell::new([0; MESSAGE_LEN]);
        static EVENTS: ConstStaticCell<[u8; MESSAGE_LEN]> = ConstStaticCell::new([0; MESSAGE_LEN]);
        static TAPE: ConstStaticCell<RefCell<Tape>> = ConstStaticCell::new(RefCell::new(Tape {
            packets: [Packet {
                after: 0,
                len: 0,
                buf: [0; PACKET_LEN],
            }; PACKETS_MAX],
            len: 0,
            written: 0,
        }));

        let tape: &'static RefCell<Tape> = TAPE.take();
        let config = LinkConfig::new(
            boot_api::IMAGES_FULL_GID,
            boot_api::IMAGES_WIRE_VERSION,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        );
        let mut server = Server::new(
            config,
            Recorder(tape),
            TX_FRAME.take(),
            RX.take().assembly_buf(PACKET_LEN),
            SCRATCH.take(),
            EVENTS.take(),
        );
        let now = Instant::from_millis(10);
        server.on_transport_up(now);
        Self {
            server: RefCell::new(server),
            tape,
            now: Cell::new(now),
            read: Cell::new(0),
            is_live: Cell::new(true),
        }
    }

    /// The next run reads what the main board sent in the first.
    pub fn rewind(&self) {
        self.is_live.set(false);
        self.read.set(0);
        self.tape.borrow_mut().written = 0;
    }
}

impl PacketSink for &Line {
    type Error = ();
    type Framing = UsbFraming;

    #[inline(never)]
    fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
        self.tape.borrow_mut().written += 1;
        if self.is_live.get() {
            let mut server = self.server.borrow_mut();
            server.on_packet(self.now.get(), packet, &mut MainBoard);
        }
        Ok(())
    }
}

impl ww_device::blocking::LimitWait for &Line {
    /// Nothing to limit: the main board takes a packet in the same call.
    fn limit_wait(&mut self, _until: Option<ww_device::Instant>) {}

    fn now(&self) -> Option<ww_device::Instant> {
        None
    }
}

impl PacketSource for &Line {
    type Error = ();

    #[inline(never)]
    fn read_packet(&mut self, buf: &mut [u8]) -> Result<Option<usize>, ()> {
        let tape = self.tape.borrow();
        let at = self.read.get();
        let Some(packet) = tape.packets[..tape.len].get(at) else {
            return Ok(None);
        };
        if packet.after > tape.written {
            return Ok(None);
        }
        buf.get_mut(..packet.len)
            .ok_or(())?
            .copy_from_slice(&packet.buf[..packet.len]);
        self.read.set(at + 1);
        Ok(Some(packet.len))
    }
}

impl Clock for Line {
    #[inline(never)]
    fn now(&self) -> Instant {
        self.now.get()
    }

    fn idle(&self) {
        self.now.set(self.now.get() + Duration::from_micros(100));
        if self.is_live.get() {
            self.server.borrow_mut().poll(self.now.get());
        }
    }
}
