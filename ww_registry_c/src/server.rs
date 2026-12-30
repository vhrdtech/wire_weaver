//! The servers behind an app, one for each framing, and the calls that start them.

use core::ffi::c_void;
use core::marker::PhantomData;
use core::mem::{ManuallyDrop, MaybeUninit};

use ww_device::blocking::{PacketSink, Server};
use ww_device::uart::{BlockingUartSink, BlockingWrite, Decoder, UART_HOST_FRAME_LEN_MAX};
use ww_device::{Instant, RxBuffer};
use ww_link::{Framing, UDP_MAX_DATAGRAM_LEN, UdpFraming, UsbFraming};
use ww_registry::Frozen;

use crate::app::{MESSAGE_LEN, WW_PACKET_LEN_MAX, WwApp, WwSend, start};
use crate::error::{WW_BAD_LENGTH, WW_NULL, WW_OK};

/// Bytes of the longest datagram either way.
pub const WW_DATAGRAM_LEN_MAX: usize = UDP_MAX_DATAGRAM_LEN;

/// Bytes of a serial line decoded at once: the longest packet, and room to read on.
const LINE_LEN: usize = 128;

const _: () = assert!(
    UART_HOST_FRAME_LEN_MAX == WW_PACKET_LEN_MAX,
    "a serial line and USB share the buffers"
);

/// An app's server, whatever its framing.
pub(crate) trait Serve {
    /// Take what was `received` and send what is due.
    fn poll(&mut self, now: Instant, received: Option<&[u8]>, api: &mut Frozen) -> u8;

    fn is_connected(&self) -> bool;
}

/// Memory for a server of any framing.
pub(crate) type ServerRoom = MaybeUninit<AnyServer>;

/// As long as the longest server and never made: naming a type links none of its code.
pub(crate) union AnyServer {
    _usb: ManuallyDrop<Packets<UsbFraming, WW_PACKET_LEN_MAX>>,
    _serial: ManuallyDrop<Serial>,
    _udp: ManuallyDrop<Packets<UdpFraming, WW_DATAGRAM_LEN_MAX>>,
}

/// An app's memory for its server.
pub(crate) struct ServerBuffers {
    pub room: &'static mut ServerRoom,
    pub tx_frame: &'static mut [u8],
    pub rx: &'static mut RxBuffer<WW_PACKET_LEN_MAX, MESSAGE_LEN>,
    pub scratch: &'static mut [u8],
    pub events: &'static mut [u8],
}

/// Put `server` into its room.
fn place<S: Serve + 'static>(room: &'static mut ServerRoom, server: S) -> &'static mut dyn Serve {
    const {
        assert!(
            size_of::<S>() <= size_of::<ServerRoom>(),
            "one of `AnyServer`"
        );
        assert!(
            align_of::<S>() <= align_of::<ServerRoom>(),
            "one of `AnyServer`"
        );
    };
    // SAFETY: long enough and aligned by the checks above, and borrowed for good by nothing else
    let room = unsafe { &mut *room.as_mut_ptr().cast::<MaybeUninit<S>>() };
    room.write(server)
}

/// The firmware's `send`.
struct Sender<F> {
    send: WwSend,
    context: *mut c_void,
    _framing: PhantomData<F>,
}

/// The firmware's `send` said that something was not sent.
struct NotSent;

impl<F> Sender<F> {
    fn new(send: WwSend, context: *mut c_void) -> Self {
        Sender {
            send,
            context,
            _framing: PhantomData,
        }
    }

    fn send(&mut self, bytes: &[u8]) -> Result<(), NotSent> {
        // SAFETY: `send` is a C function that reads `len` bytes and takes its own context
        let is_sent = unsafe { (self.send)(self.context, bytes.as_ptr(), bytes.len()) };
        if is_sent { Ok(()) } else { Err(NotSent) }
    }
}

impl<F: Framing> PacketSink for Sender<F> {
    type Error = NotSent;
    type Framing = F;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), NotSent> {
        self.send(packet)
    }
}

/// The transmitter of a serial line.
struct Line(Sender<()>);

impl BlockingWrite for Line {
    type Error = NotSent;

    fn write_all(&mut self, bytes: &[u8]) -> Result<(), NotSent> {
        self.0.send(bytes)
    }
}

/// From the start on, and again after something that was not sent.
fn bring_up<P: PacketSink>(server: &mut Server<'static, P>, now: Instant) {
    if !server.is_transport_up() {
        server.on_transport_up(now);
    }
}

/// Send what is due.
fn send_due<P: PacketSink>(server: &mut Server<'static, P>, now: Instant, api: &mut Frozen) {
    let link = server.link();
    let here = link.is_up().then(|| link.connection());
    let mut out = server.sink(now);
    if api.poll(now, |caller| Some(caller) == here, &mut out) {
        // a packet that was not sent takes the transport down, which the next call sees
        _ = out.sink.flush();
    }
    _ = server.poll(now);
}

/// The server of a medium that keeps packets of up to `LEN_MAX` bytes apart.
pub(crate) struct Packets<F: Framing, const LEN_MAX: usize>(Server<'static, Sender<F>>);

impl<F: Framing, const LEN_MAX: usize> Serve for Packets<F, LEN_MAX> {
    fn poll(&mut self, now: Instant, received: Option<&[u8]>, api: &mut Frozen) -> u8 {
        if received.is_some_and(|packet| packet.len() > LEN_MAX) {
            return WW_BAD_LENGTH;
        }
        bring_up(&mut self.0, now);
        if let Some(packet) = received {
            _ = self.0.on_packet(now, packet, api);
        }
        send_due(&mut self.0, now, api);
        WW_OK
    }

    fn is_connected(&self) -> bool {
        self.0.is_up()
    }
}

/// The server of a serial line, whose bytes come in pieces of any length.
pub(crate) struct Serial {
    server: Server<'static, BlockingUartSink<Line>>,
    decoder: Decoder<[u8; LINE_LEN]>,
}

impl Serve for Serial {
    fn poll(&mut self, now: Instant, received: Option<&[u8]>, api: &mut Frozen) -> u8 {
        bring_up(&mut self.server, now);
        let mut left = received.unwrap_or_default();
        while !left.is_empty() {
            let staging = self.decoder.staging_buf();
            let len = left.len().min(staging.len());
            let (Some((piece, rest)), Some(to)) =
                (left.split_at_checked(len), staging.get_mut(..len))
            else {
                break;
            };
            to.copy_from_slice(piece);
            left = rest;
            self.decoder.commit(len);
            while let Some(packet) = self.decoder.next_packet() {
                _ = self.server.on_packet(now, packet, api);
            }
        }
        send_due(&mut self.server, now, api);
        WW_OK
    }

    fn is_connected(&self) -> bool {
        self.server.is_up()
    }
}

/// Fix the API and serve it over USB, or another medium that keeps packets apart and loses none.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new). `send` may be called with `context` from where this,
/// [ww_received](crate::ww_received) and [ww_poll](crate::ww_poll) are called.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_start(
    app: *mut WwApp,
    send: Option<WwSend>,
    context: *mut c_void,
) -> u8 {
    let Some(send) = send else {
        return WW_NULL;
    };
    // SAFETY: by this function's own condition
    unsafe {
        start(app, |api, buffers| {
            let server = Server::new(
                api.link_config(),
                Sender::<UsbFraming>::new(send, context),
                buffers.tx_frame,
                buffers.rx.assembly_buf(WW_PACKET_LEN_MAX),
                buffers.scratch,
                buffers.events,
            );
            place(buffers.room, Packets::<_, WW_PACKET_LEN_MAX>(server))
        })
    }
}

/// Fix the API and serve it over a serial line.
///
/// # Safety
///
/// As for [ww_start].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_start_serial(
    app: *mut WwApp,
    send: Option<WwSend>,
    context: *mut c_void,
) -> u8 {
    let Some(send) = send else {
        return WW_NULL;
    };
    // SAFETY: by this function's own condition
    unsafe {
        start(app, |api, buffers| {
            let server = Server::new(
                api.link_config(),
                BlockingUartSink::new(Line(Sender::new(send, context))),
                buffers.tx_frame,
                buffers.rx.assembly_buf(UART_HOST_FRAME_LEN_MAX),
                buffers.scratch,
                buffers.events,
            );
            let decoder = Decoder::new([0; LINE_LEN], UART_HOST_FRAME_LEN_MAX);
            place(buffers.room, Serial { server, decoder })
        })
    }
}

/// What [ww_start_udp] takes beside the storage, `WW_UDP_BUFFERS` of the header.
#[repr(C)]
struct UdpBuffers {
    tx_frame: [u8; WW_DATAGRAM_LEN_MAX],
    rx: RxBuffer<WW_DATAGRAM_LEN_MAX, MESSAGE_LEN>,
}

/// What the header counts for them.
pub(crate) const UDP_BUFFERS_LEN: usize = 3160;

const _: () = {
    assert!(
        size_of::<UdpBuffers>() == UDP_BUFFERS_LEN,
        "WW_UDP_BUFFERS_LEN"
    );
    assert!(align_of::<UdpBuffers>() == 1, "bytes in any memory");
};

/// Fix the API and serve it over UDP, in `buffers` of the caller for whole datagrams.
///
/// # Safety
///
/// As for [ww_start]; `buffers` is null or points to `buffers_len` bytes that nothing else uses from now on.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_start_udp(
    app: *mut WwApp,
    send: Option<WwSend>,
    context: *mut c_void,
    buffers: *mut u8,
    buffers_len: usize,
) -> u8 {
    let Some(send) = send else {
        return WW_NULL;
    };
    if buffers.is_null() {
        return WW_NULL;
    }
    if buffers_len < UDP_BUFFERS_LEN {
        return WW_BAD_LENGTH;
    }
    // SAFETY: by this function's own conditions; the buffers are arrays of bytes, long enough by the check above
    unsafe {
        start(app, |api, app_buffers| {
            buffers.write_bytes(0, UDP_BUFFERS_LEN);
            let UdpBuffers { tx_frame, rx } = &mut *buffers.cast::<UdpBuffers>();
            let server = Server::new(
                api.link_config(),
                Sender::<UdpFraming>::new(send, context),
                tx_frame,
                rx.assembly_buf(WW_DATAGRAM_LEN_MAX),
                app_buffers.scratch,
                app_buffers.events,
            );
            place(app_buffers.room, Packets::<_, WW_DATAGRAM_LEN_MAX>(server))
        })
    }
}
