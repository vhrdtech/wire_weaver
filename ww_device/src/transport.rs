//! Async message-level transport, mirroring the host side (`wire_weaver_client`): the link core speaks
//! `(kind, payload)` pairs, how they get onto the medium is up to the implementation. Frame-based
//! media (USB, CAN, UDP, ...) use [FramedTx] and [FramedRx] over a packet level [PacketSink] and
//! [PacketSource]. Stream media that lose nothing (RTT, TCP, ...) use [StreamTx] and [StreamRx] over a byte
//! level [StreamSink] and [StreamSource]; a UART does lose bytes, [uart](crate::uart) makes packets of its stream.

use core::future::Future;
use core::marker::PhantomData;
use core::time::Duration;

use crate::SessionKey;
use crate::time::Instant;
use wire_weaver::{ConnectionId, Priority};
use ww_framer::SlotStats;
use ww_framer::prefix::FrameCtx;
use ww_framer::prefix::PrefixStats;
use ww_framer::traits::{Checksum, FrameReader, FrameWriter, Head, Tail};
use ww_link::hello::{HELLO_FRAME_MAX, HELLO_LEN};
use ww_link::{
    CONTROL_PRIORITY, Framing, FramingRx, FramingTx, Hello, Kind, OutOfBand, UsbFraming,
};
#[cfg(feature = "std")]
use ww_link::{FramingRxOwned, FramingTxOwned};
use ww_tap::{Dir, NoTap, Tap};

use crate::fmt::warn;

/// Framer used by [FramedTx] with the [Framing] `F` of its [PacketSink], USB by default.
pub type TxFramer<'a, F = UsbFraming> = FramingTx<'a, F>;
/// Framer used by [FramedRx] with the [Framing] `F` of its [PacketSource], USB by default.
pub type RxFramer<'a, F = UsbFraming, K = (), const N: usize = 1> = FramingRx<'a, F, K, N>;

/// Whom a received message was sent to and how urgent it is, from the medium's own header (a CAN identifier).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Addressed {
    pub to: Destination,
    pub priority: Priority,
    /// When its last frame started on the wire, by the receiver's controller (CAN with hardware timestamps, see
    /// [CanRxFrame::stamp](crate::can::CanRxFrame::stamp)). `None` on a medium that doesn't tell.
    pub stamp: Option<Instant>,
}

impl Addressed {
    /// To this device, [Priority::NORMAL]: a medium whose messages carry neither.
    pub const DEVICE: Addressed = Addressed {
        to: Destination::Device,
        priority: Priority::NORMAL,
        stamp: None,
    };
}

/// Whom a message was sent to on a medium that has more than one device.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Destination {
    /// This device alone.
    Device,
    /// The members of a group, by its number from 0.
    Group(u8),
    /// Every device.
    All,
}

/// Message tx half.
pub trait MessageTx {
    type Error;
    /// Who messages go to on a medium several hosts share ([LinkTable](crate::link::LinkTable), TR-28): the
    /// [MessageRx::Key] of the host's session. `()` on a medium with one host.
    type Key: Copy + PartialEq;
    /// What is kept per host while messages go to another ([switch_to](Self::switch_to)), the framer's frame
    /// counter for [FramedTx]. `()` on a medium with one host.
    type PeerState: Copy + Default;

    /// Write a message of `priority` ([ww_link::CONTROL_PRIORITY] for the link's own). Implementations may hold it
    /// back until a frame is full or [flush](Self::flush) is called; a medium that carries the priority (CAN) puts it
    /// in the message's frames.
    fn write_message(
        &mut self,
        kind: u8,
        priority: Priority,
        message: &[u8],
    ) -> impl Future<Output = Result<(), Self::Error>>;

    /// Send whatever is held back, even if the frame is not full. No-op if nothing is pending.
    fn flush(&mut self) -> impl Future<Output = Result<(), Self::Error>>;

    /// Drop anything held back, called when the medium goes down.
    fn reset(&mut self);

    /// A host started link setup ([Transmit::NewSession](crate::link::Transmit::NewSession)): drop anything held
    /// back and start the framer's next session (`Tx::new_session` in `ww_framer`), so that the reply starts in
    /// a fresh frame. [reset](Self::reset) by default, for media without a framer.
    fn new_session(&mut self) {
        self.reset();
    }

    /// Send what follows to `to`, called after [flush](Self::flush): `state` is what this returned when `to` was
    /// switched away from last, `Default` for a host not sent to before; returns the state of the host switched
    /// away from. A server of one session never calls it.
    fn switch_to(&mut self, to: Self::Key, state: Self::PeerState) -> Self::PeerState;

    /// Whether urgent events from outside of the server's loop can pass a message in progress (`can::UrgentQueue`,
    /// TR-35). False by default: the code for them is left out.
    const URGENT: bool = false;

    /// Wait until such an event waits. Cancel-safe. Never ready by default.
    fn wait_urgent(&mut self) -> impl Future<Output = ()> {
        core::future::pending()
    }

    /// Send the next of them, ahead of what is held back. No-op when none waits.
    fn write_urgent(&mut self) -> impl Future<Output = Result<(), Self::Error>> {
        core::future::ready(Ok(()))
    }

    /// The session in `slot` is up with this host, or down (`None`): where such events go.
    fn set_session(&mut self, slot: usize, host: Option<(ConnectionId, Self::Key)>) {
        let _ = (slot, host);
    }

    /// Have the medium note when the next frame starts on the wire, under `mark`. By default nothing, for media that
    /// can't tell.
    fn mark(&mut self, mark: u8) {
        let _ = mark;
    }

    /// The next frame holds a published value that is `age` old already. A medium that drops old values counts from there
    /// ([MaxAge](crate::can::age::MaxAge) on CAN). By default nothing.
    fn set_age(&mut self, age: Duration) {
        let _ = age;
    }

    /// Send the device's hello ([Transmit::Hello](crate::link::Transmit::Hello)): in the medium's frozen frame,
    /// alone, outside the framer ([Framing::hello_frame]). By default, for media without a frozen frame yet, as a
    /// [Kind::Hello] message, flushed.
    fn write_hello(&mut self, hello: &Hello) -> impl Future<Output = Result<(), Self::Error>> {
        let payload = hello.to_bytes();
        async move {
            self.write_message(Kind::Hello as u8, CONTROL_PRIORITY, &payload)
                .await?;
            self.flush().await
        }
    }
}

/// Message rx half.
///
/// Receiving is split into a cancel-safe wait and a separate access to the message, so that the
/// wait can be used in a `select` with other futures, and a message can be processed without
/// holding a borrow from the future.
pub trait MessageRx {
    type Error;
    /// The sender of a message on a medium several hosts share (a bus node id, a UDP address), see
    /// [LinkTable](crate::link::LinkTable). `()` on a medium with one host.
    type Key: Copy + PartialEq;

    /// Wait until [message](Self::message) returns Some.
    ///
    /// Must be cancel-safe: dropping the future must not lose data. This is natural when any
    /// partially received state lives in `self` (e.g., a framer's staging buffer), not in the future.
    ///
    /// An error means the medium went down, [wait_connected](Self::wait_connected) is awaited next.
    fn wait_message(&mut self) -> impl Future<Output = Result<(), Self::Error>>;

    /// Message received by [wait_message](Self::wait_message), if any, with its sender.
    fn message(&self) -> Option<(Self::Key, u8, &[u8])>;

    /// Whom that message was sent to. [Addressed::DEVICE] by default, for media whose messages don't say.
    fn addressed(&self) -> Addressed {
        Addressed::DEVICE
    }

    /// Done with the current message, next [wait_message](Self::wait_message) moves to the next one.
    fn consume(&mut self);

    /// Bytes received so far, those of a message still coming in included: when it moved, the host is alive although
    /// no message is complete ([DeviceLink::on_bytes](crate::link::DeviceLink::on_bytes)). Any other value than the
    /// last one counts. Always 0 by default, for media whose messages are too short to matter.
    fn received(&self) -> u64 {
        0
    }

    /// Wait until the medium is usable (e.g., USB configured by the host). Must be cancel-safe.
    fn wait_connected(&mut self) -> impl Future<Output = ()>;

    /// Drop anything partially received, called when the medium goes down.
    fn reset(&mut self);

    /// Longest message that can be received.
    fn max_message_len(&self) -> usize;
}

/// Packet (frame) level sink, e.g., USB IN endpoint.
pub trait PacketSink {
    type Error;
    /// How messages are packed into this medium's packets, the same as the host uses (e.g., [UsbFraming] or
    /// `UdpFraming` from [ww_link]).
    type Framing: Framing;
    /// Who packets go to on a medium several hosts share, the [PacketSource::Key] of the host. `()` on a medium
    /// with one host.
    type Key: Copy + PartialEq;

    /// Whether [write_frame](Self::write_frame) uses [FrameMeta::priority]: then a frame holds messages of one
    /// priority, the frame being filled is sent before a message of another. False by default: frames are packed
    /// whatever the priority, and [FrameMeta::priority] is [Priority::NORMAL].
    const USES_PRIORITY: bool = false;

    /// See [MessageTx::URGENT].
    const URGENT: bool = false;

    /// See [MessageTx::wait_urgent].
    fn wait_urgent(&mut self) -> impl Future<Output = ()> {
        core::future::pending()
    }

    /// Send the next urgent event, if it may go before a frame of `passing`, or whatever its priority with `None`,
    /// between two messages.
    fn write_urgent(
        &mut self,
        passing: Option<Priority>,
    ) -> impl Future<Output = Result<(), Self::Error>> {
        let _ = passing;
        core::future::ready(Ok(()))
    }

    /// See [MessageTx::set_session].
    fn set_session(&mut self, slot: usize, host: Option<(ConnectionId, Self::Key)>) {
        let _ = (slot, host);
    }

    /// Send the next packets to `to` ([MessageTx::switch_to]).
    fn switch_to(&mut self, to: Self::Key);

    /// See [MessageTx::mark].
    fn mark(&mut self, mark: u8) {
        let _ = mark;
    }

    /// See [MessageTx::set_age].
    fn set_age(&mut self, age: Duration) {
        let _ = age;
    }

    /// Write one packet. Should fail eventually if the other side does not read, so that the device
    /// notices a host that is gone without disconnecting.
    fn write_packet(&mut self, packet: &[u8]) -> impl Future<Output = Result<(), Self::Error>>;

    /// Write one frame of the framer with what goes beside its bytes, in the medium's metadata (a CAN identifier).
    /// [write_packet](Self::write_packet) by default, for media without any.
    fn write_frame(
        &mut self,
        frame: &[u8],
        meta: FrameMeta<OutOfBand<Self::Framing>>,
    ) -> impl Future<Output = Result<(), Self::Error>> {
        let _ = meta;
        self.write_packet(frame)
    }
}

/// The sender of a frame as a [PacketSource] tells it: the key its messages are reassembled by, and the session of
/// the host it belongs to. They are the same on most media; on CAN the framer keeps a slot per source and priority
/// class (`ww_link::can::CanSender`), and the session is the source node.
pub trait FrameKey: Copy + PartialEq {
    /// The [MessageRx::Key] of the sender's session.
    type Session: Copy + PartialEq;

    fn session(self) -> Self::Session;
}

impl<K: SessionKey> FrameKey for K {
    type Session = K;

    #[inline(always)]
    fn session(self) -> K {
        self
    }
}

/// A CAN sender's messages are reassembled per priority class, its session is its source.
impl FrameKey for ww_link::can::CanSender {
    type Session = ww_link::can::SourceId;

    #[inline(always)]
    fn session(self) -> Self::Session {
        self.source
    }
}

/// A frame [PacketSource::read_frame] read into its buffer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ReceivedFrame<K, O> {
    /// The frame's length in the buffer.
    pub len: usize,
    /// Its sender.
    pub key: K,
    /// The framer head's bits it carried out of band, see [FrameMeta::out_of_band].
    pub out_of_band: O,
    /// Frames of the sender were lost before this one, as the medium sees it (a CAN transfer count): the framer
    /// drops the sender's split message before it takes this frame.
    pub gap: bool,
}

/// The [ReceivedFrame] of a [PacketSource].
pub type ReceivedFrameOf<P> =
    ReceivedFrame<<P as PacketSource>::Key, OutOfBand<<P as PacketSource>::Framing>>;

/// What a frame carries beside its bytes, on a medium whose frames have metadata (the identifier of a CAN frame).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct FrameMeta<O> {
    /// The framer head's bits that go out of band (`ww_framer::traits::Head::OutOfBand`), `()` but on CAN.
    pub out_of_band: O,
    /// The priority of the frame's messages, see [PacketSink::USES_PRIORITY].
    pub priority: Priority,
}

/// Packet (frame) level source, e.g., USB OUT endpoint.
pub trait PacketSource {
    type Error;
    /// How messages are packed into this medium's packets, see [PacketSink::Framing].
    type Framing: Framing;
    /// The sender of a packet on a medium several senders share (CAN: source id and priority class), `()` on a
    /// medium with one sender. The framer reassembles each sender's messages apart, see
    /// [ww_framer::FramedRx#senders]; [FrameKey::session] is the host it belongs to.
    type Key: FrameKey;

    /// Largest packet that can be received.
    fn max_packet_len(&self) -> usize;

    /// Read one packet into `buf`, which is at least [max_packet_len](Self::max_packet_len) long. Returns its
    /// length and its sender. Must be cancel-safe.
    fn read_packet(
        &mut self,
        buf: &mut [u8],
    ) -> impl Future<Output = Result<(usize, Self::Key), Self::Error>>;

    /// Same as [read_packet](Self::read_packet), with the framer head's bits the frame carried out of band (in a
    /// CAN identifier, see [FrameMeta::out_of_band]). [read_packet](Self::read_packet) by default, for media
    /// without any. Must be cancel-safe.
    fn read_frame(
        &mut self,
        buf: &mut [u8],
    ) -> impl Future<Output = Result<ReceivedFrameOf<Self>, Self::Error>> {
        let read = self.read_packet(buf);
        async move {
            let (len, key) = read.await?;
            Ok(ReceivedFrame {
                len,
                key,
                out_of_band: Default::default(),
                gap: false,
            })
        }
    }

    /// Whom the last frame read was sent to, which holds for every message it completes: a sender addresses a whole
    /// frame, and the pieces of a message, alike. [Addressed::DEVICE] by default, for media whose frames don't say.
    fn addressed(&self) -> Addressed {
        Addressed::DEVICE
    }

    /// The hello of `sender` arrived, which starts a new session: a source that counts its senders' frames forgets
    /// where they were. Does nothing by default.
    fn session_started(&mut self, _sender: Self::Key) {}

    /// Wait until the medium is usable. Must be cancel-safe.
    fn wait_connected(&mut self) -> impl Future<Output = ()>;
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum FramedError<E> {
    /// Packet sink or source failed.
    Transport(E),
    /// Message does not fit into the framer at all, a bug or wrong buffer sizes.
    Framing,
}

/// [MessageTx] over a [PacketSink], packing messages into frames with [ww_framer] in the sink's
/// [Framing](PacketSink::Framing). Messages and frames go to the [Tap] `T` as they are sent ([NoTap] by default,
/// which compiles away).
///
/// The framer `F` borrows its frame buffer for `'a` by default ([FramedTx::new]); `OwnedFramedTx` owns it (feature
/// `std`), for a sender that must not borrow, such as a connection a host server hands out.
pub struct FramedTx<'a, P: PacketSink, T = NoTap, F = TxFramer<'a, <P as PacketSink>::Framing>> {
    framer: F,
    sink: P,
    tap: T,
    /// The priority of the messages in the frame being filled, kept for a sink that [uses
    /// it](PacketSink::USES_PRIORITY).
    priority: Priority,
    _buf: PhantomData<&'a mut [u8]>,
}

/// [FramedTx] with a frame buffer of its own.
#[cfg(feature = "std")]
pub type OwnedFramedTx<P, T = NoTap> =
    FramedTx<'static, P, T, FramingTxOwned<<P as PacketSink>::Framing>>;

impl<'a, P: PacketSink> FramedTx<'a, P> {
    /// `frame_buf` must be exactly the maximum packet size.
    pub fn new(sink: P, frame_buf: &'a mut [u8]) -> Self {
        Self::with_tap(sink, frame_buf, NoTap)
    }
}

impl<'a, P: PacketSink, T: Tap> FramedTx<'a, P, T> {
    /// Same as [FramedTx::new], with a link tap.
    pub fn with_tap(sink: P, frame_buf: &'a mut [u8], tap: T) -> Self {
        FramedTx {
            framer: TxFramer::<P::Framing>::new(frame_buf),
            sink,
            tap,
            priority: Priority::NORMAL,
            _buf: PhantomData,
        }
    }
}

#[cfg(feature = "std")]
impl<P: PacketSink> OwnedFramedTx<P> {
    /// Same as [FramedTx::new], with a frame buffer of `frame_len` bytes of its own: exactly the maximum packet
    /// size.
    pub fn owned(sink: P, frame_len: usize) -> Self {
        Self::owned_with_tap(sink, frame_len, NoTap)
    }
}

#[cfg(feature = "std")]
impl<P: PacketSink, T: Tap> OwnedFramedTx<P, T> {
    /// Same as [FramedTx::owned], with a link tap.
    pub fn owned_with_tap(sink: P, frame_len: usize, tap: T) -> Self {
        FramedTx {
            framer: FramingTxOwned::<P::Framing>::new(frame_len),
            sink,
            tap,
            priority: Priority::NORMAL,
            _buf: PhantomData,
        }
    }
}

impl<P: PacketSink, T: Tap, F: FrameWriter<UserKind = u8, OutOfBand = OutOfBand<P::Framing>>>
    FramedTx<'_, P, T, F>
{
    pub fn sink_mut(&mut self) -> &mut P {
        &mut self.sink
    }

    pub fn tap_mut(&mut self) -> &mut T {
        &mut self.tap
    }

    /// Returns false if there was nothing to send.
    async fn send_frame(&mut self) -> Result<bool, FramedError<P::Error>> {
        let Some((len, out_of_band)) = self.framer.flush_frame() else {
            return Ok(false);
        };
        let priority = if P::USES_PRIORITY {
            self.priority
        } else {
            Priority::NORMAL
        };
        if P::URGENT {
            // one per frame, so that the message in progress gets to its end (TR-35)
            self.sink
                .write_urgent(Some(priority))
                .await
                .map_err(FramedError::Transport)?;
        }
        let frame = &self.framer.buf()[..len];
        // at submit time; nothing of the tap is used after the await, which would grow the future also with NoTap
        if self.tap.wants_frames() {
            self.tap.frame(Dir::Tx, frame);
        }
        let meta = FrameMeta {
            out_of_band,
            priority,
        };
        self.sink
            .write_frame(frame, meta)
            .await
            .map_err(FramedError::Transport)?;
        Ok(true)
    }
}

impl<P: PacketSink, T: Tap, F: FrameWriter<UserKind = u8, OutOfBand = OutOfBand<P::Framing>>>
    MessageTx for FramedTx<'_, P, T, F>
{
    type Error = FramedError<P::Error>;
    type Key = P::Key;
    type PeerState = FrameCtx;
    const URGENT: bool = P::URGENT;

    fn wait_urgent(&mut self) -> impl Future<Output = ()> {
        self.sink.wait_urgent()
    }

    async fn write_urgent(&mut self) -> Result<(), Self::Error> {
        self.sink
            .write_urgent(None)
            .await
            .map_err(FramedError::Transport)
    }

    fn set_session(&mut self, slot: usize, host: Option<(ConnectionId, P::Key)>) {
        self.sink.set_session(slot, host);
    }

    async fn write_message(
        &mut self,
        kind: u8,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), Self::Error> {
        if self.tap.wants_messages() {
            self.tap.message(Dir::Tx, kind, message);
        }
        if P::USES_PRIORITY && priority != self.priority {
            // a frame carries one priority: what was written goes first
            self.send_frame().await?;
            self.priority = priority;
        }
        loop {
            match self.framer.write(kind, message) {
                Ok(true) => return Ok(()),
                Ok(false) => {
                    // frame is full (or the message continues into the next one): send and retry
                    if !self.send_frame().await? {
                        return Err(FramedError::Framing);
                    }
                }
                Err(()) => return Err(FramedError::Framing),
            }
        }
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.send_frame().await.map(|_| ())
    }

    fn reset(&mut self) {
        self.framer.reset();
    }

    fn new_session(&mut self) {
        self.framer.new_session();
    }

    /// Each host has a frame counter of its own, so that its receiver sees no gap.
    fn switch_to(&mut self, to: P::Key, state: FrameCtx) -> FrameCtx {
        let left = self.framer.frame_ctx();
        self.framer.continue_at(state);
        self.sink.switch_to(to);
        left
    }

    fn mark(&mut self, mark: u8) {
        self.sink.mark(mark);
    }

    fn set_age(&mut self, age: Duration) {
        self.sink.set_age(age);
    }

    async fn write_hello(&mut self, hello: &Hello) -> Result<(), Self::Error> {
        let mut buf = [0u8; HELLO_FRAME_MAX];
        let own =
            P::Framing::hello_frame(hello, &mut buf).filter(|&n| n <= self.framer.buf().len());
        if own.is_none() {
            // a medium without a frozen frame, or packets too short for it (an 8 or 16 byte USB endpoint): framed
            self.write_message(Kind::Hello as u8, CONTROL_PRIORITY, &hello.to_bytes())
                .await?;
        }
        // whatever the framer holds goes first, also when the hello is a packet of its own
        self.send_frame().await?;
        let Some(frame) = own.and_then(|len| buf.get(..len)) else {
            return Ok(());
        };
        if self.tap.wants_messages() {
            self.tap
                .message(Dir::Tx, Kind::Hello as u8, &hello.to_bytes());
        }
        if self.tap.wants_frames() {
            self.tap.frame(Dir::Tx, frame);
        }
        self.sink
            .write_packet(frame)
            .await
            .map_err(FramedError::Transport)
    }
}

/// [MessageRx] over a [PacketSource], reassembling messages with [ww_framer] in the source's
/// [Framing](PacketSource::Framing). Packets are received directly into the framer's buffer, without an extra
/// copy. Frames and messages go to the [Tap] `T` as they are received ([NoTap] by default, which compiles away).
///
/// The framer `F` borrows its assembly buffer for `'a` by default ([FramedRx::new]); `OwnedFramedRx` owns it
/// (feature `std`).
pub struct FramedRx<
    'a,
    P: PacketSource,
    T = NoTap,
    F = RxFramer<'a, <P as PacketSource>::Framing, <P as PacketSource>::Key>,
> {
    framer: F,
    source: P,
    max_message_len: usize,
    /// A message is ready and not consumed yet
    ready: bool,
    /// The ready message is a hello found outside the framer ([Framing::find_hello]): its sender and payload
    hello: Option<(SessionOf<P>, [u8; HELLO_LEN])>,
    tap: T,
    _buf: PhantomData<&'a mut [u8]>,
}

/// The session key of a [PacketSource]'s senders, see [FrameKey].
pub type SessionOf<P> = <<P as PacketSource>::Key as FrameKey>::Session;

/// [FramedRx] with an assembly buffer of its own.
#[cfg(feature = "std")]
pub type OwnedFramedRx<P, T = NoTap> =
    FramedRx<'static, P, T, FramingRxOwned<<P as PacketSource>::Framing, <P as PacketSource>::Key>>;

impl<'a, P: PacketSource> FramedRx<'a, P> {
    /// `assembly_buf` must hold one maximum message plus one maximum packet, the rest is reported
    /// to the host as the maximum message length. Use [RxBuffer::assembly_buf](crate::RxBuffer::assembly_buf)
    /// to get exactly the desired maximum message length.
    pub fn new(source: P, assembly_buf: &'a mut [u8]) -> Self {
        Self::with_tap(source, assembly_buf, NoTap)
    }
}

impl<'a, P: PacketSource, T: Tap> FramedRx<'a, P, T> {
    /// Same as [FramedRx::new], with a link tap.
    pub fn with_tap(source: P, assembly_buf: &'a mut [u8], tap: T) -> Self {
        let assembly_len = assembly_buf.len();
        Self::with_framer(
            source,
            RxFramer::<P::Framing, P::Key>::new(assembly_buf),
            assembly_len,
            tap,
        )
    }
}

impl<'a, P: PacketSource, const N: usize>
    FramedRx<'a, P, NoTap, RxFramer<'a, P::Framing, P::Key, N>>
{
    /// Same as [FramedRx::new], with `N` slots of `slot_len` bytes for the senders [PacketSource::Key] tells
    /// apart (see [ww_framer::FramedRx#senders]). `assembly_buf` holds `N * slot_len` plus one maximum packet,
    /// `slot_len` is reported to the host as the maximum message length.
    pub fn with_slots(source: P, assembly_buf: &'a mut [u8], slot_len: usize) -> Self {
        Self::with_slots_and_tap(source, assembly_buf, slot_len, NoTap)
    }
}

impl<'a, P: PacketSource, T: Tap, const N: usize>
    FramedRx<'a, P, T, RxFramer<'a, P::Framing, P::Key, N>>
{
    /// Same as [FramedRx::with_slots], with a link tap.
    pub fn with_slots_and_tap(
        source: P,
        assembly_buf: &'a mut [u8],
        slot_len: usize,
        tap: T,
    ) -> Self {
        let max_packet_len = source.max_packet_len();
        let mut this = Self::with_framer(
            source,
            RxFramer::<P::Framing, P::Key, N>::with_slots(assembly_buf, slot_len),
            N * slot_len + max_packet_len,
            tap,
        );
        this.max_message_len = slot_len;
        this
    }
}

#[cfg(feature = "std")]
impl<P: PacketSource> OwnedFramedRx<P> {
    /// Same as [FramedRx::new], with an assembly buffer of its own for messages of up to `max_message_len` bytes
    /// (one maximum packet more is added).
    pub fn owned(source: P, max_message_len: usize) -> Self {
        Self::owned_with_tap(source, max_message_len, NoTap)
    }
}

#[cfg(feature = "std")]
impl<P: PacketSource, T: Tap> OwnedFramedRx<P, T> {
    /// Same as [FramedRx::owned], with a link tap.
    pub fn owned_with_tap(source: P, max_message_len: usize, tap: T) -> Self {
        let assembly_len = max_message_len + source.max_packet_len();
        Self::with_framer(
            source,
            FramingRxOwned::<P::Framing, P::Key>::new(assembly_len),
            assembly_len,
            tap,
        )
    }
}

impl<P: PacketSource, T: Tap, F: FrameReader<UserKind = u8, Key = P::Key>> FramedRx<'_, P, T, F> {
    fn with_framer(source: P, framer: F, assembly_len: usize, tap: T) -> Self {
        let max_packet_len = source.max_packet_len();
        debug_assert!(
            assembly_len > max_packet_len,
            "the assembly buffer holds a packet and more"
        );
        FramedRx {
            framer,
            source,
            max_message_len: assembly_len.saturating_sub(max_packet_len),
            ready: false,
            hello: None,
            tap,
            _buf: PhantomData,
        }
    }

    pub fn source_mut(&mut self) -> &mut P {
        &mut self.source
    }

    pub fn tap_mut(&mut self) -> &mut T {
        &mut self.tap
    }

    /// Lost, duplicated, reordered and previous-session frames seen so far, all zeros without a frame prefix.
    pub fn prefix_stats(&self) -> PrefixStats {
        self.framer.prefix_stats()
    }

    /// Split messages dropped because their sender's slot was taken, see [ww_framer::FramedRx#senders].
    pub fn slot_stats(&self) -> SlotStats {
        self.framer.slot_stats()
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum RxError<E> {
    Transport(E),
}

impl<
    P: PacketSource,
    T: Tap,
    F: FrameReader<UserKind = u8, Key = P::Key, OutOfBand = OutOfBand<P::Framing>>,
> MessageRx for FramedRx<'_, P, T, F>
{
    type Error = RxError<P::Error>;
    type Key = SessionOf<P>;

    async fn wait_message(&mut self) -> Result<(), Self::Error> {
        loop {
            if self.ready {
                return Ok(());
            }
            // Consumes the previous message (if any) and tries to assemble the next one from what
            // is already staged, before reading more.
            self.framer.reassemble();
            if let Some((key, kind, _)) = self.framer.keyed_message() {
                // a medium without a hello frame of its own (CAN) sends it as any other message
                if kind == Kind::Hello as u8 {
                    self.source.session_started(key);
                }
                if self.tap.wants_messages()
                    && let Some((kind, message)) = self.framer.message()
                {
                    self.tap.message(Dir::Rx, kind, message);
                }
                self.ready = true;
                return Ok(());
            }
            let max_packet_len = self.source.max_packet_len();
            if self.framer.free() < max_packet_len {
                // only possible if the host sent a message larger than advertised
                warn!("rx assembly buffer overflow, dropping partial message");
                self.framer.reset();
            }
            let buf = &mut self.framer.staging_buf()[..max_packet_len];
            let ReceivedFrame {
                len,
                key,
                out_of_band,
                gap,
            } = self
                .source
                .read_frame(buf)
                .await
                .map_err(RxError::Transport)?;
            if self.tap.wants_frames() {
                self.tap.frame(Dir::Rx, &self.framer.staging_buf()[..len]);
            }
            // every packet is checked for a hello before the framer sees it: a host whose framer is of another
            // generation is still understood, and its hello starts a new session, so the framer drops what it held
            // of that host
            if let Some(hello) = P::Framing::find_hello(&self.framer.staging_buf()[..len]) {
                self.framer.restart(key);
                self.source.session_started(key);
                let payload = hello.to_bytes();
                if self.tap.wants_messages() {
                    self.tap.message(Dir::Rx, Kind::Hello as u8, &payload);
                }
                self.hello = Some((key.session(), payload));
                self.ready = true;
                return Ok(());
            }
            if gap {
                self.framer.abort(key);
            }
            // cannot fail, buf was taken from the free area
            _ = self.framer.commit_staged_with(key, out_of_band, len);
        }
    }

    fn message(&self) -> Option<(SessionOf<P>, u8, &[u8])> {
        match (&self.hello, self.ready) {
            (Some((key, hello)), true) => Some((*key, Kind::Hello as u8, hello)),
            (None, true) => self
                .framer
                .keyed_message()
                .map(|(key, kind, message)| (key.session(), kind, message)),
            _ => None,
        }
    }

    // a frame is read only once every message of those before it was handed out
    fn addressed(&self) -> Addressed {
        self.source.addressed()
    }

    fn consume(&mut self) {
        self.ready = false;
        self.hello = None;
    }

    async fn wait_connected(&mut self) {
        self.source.wait_connected().await
    }

    fn reset(&mut self) {
        self.framer.reset();
        self.ready = false;
        self.hello = None;
    }

    fn max_message_len(&self) -> usize {
        self.max_message_len
    }
}

/// Byte stream sink, e.g., RTT up channel or UART TX.
pub trait StreamSink {
    type Error;

    /// Write all the bytes. Should fail eventually if the other side does not read, so that the
    /// device notices a host that is gone without disconnecting.
    fn write_all(&mut self, bytes: &[u8]) -> impl Future<Output = Result<(), Self::Error>>;
}

/// Byte stream source, e.g., RTT down channel or UART RX.
pub trait StreamSource {
    type Error;

    /// Read at least one byte into `buf`, returns how many were read. Must be cancel-safe.
    fn read(&mut self, buf: &mut [u8]) -> impl Future<Output = Result<usize, Self::Error>>;

    /// Wait until the medium is usable. Must be cancel-safe. Return right away if the medium has
    /// no notion of being connected (RTT, UART).
    fn wait_connected(&mut self) -> impl Future<Output = ()>;
}

/// Bytes a framer adds to a message at most: longest head, checksum and tail. Used to size
/// [StreamTx] and [StreamRx] buffers.
pub const fn stream_overhead<H: Head, C: Checksum, T: Tail>() -> usize {
    H::MAX_HEAD_SIZE + C::LEN_BYTES_FULL + T::LEN_BYTES
}

/// [MessageTx] over a [StreamSink], packing messages into chunks with [ww_framer].
///
/// Chunk boundaries are not preserved by a stream, so messages are never split across chunks
/// (see `Tx::write_full` in [ww_framer]) and the chunk buffer bounds the longest message that can be sent.
/// `H`, `C`, `T` is the framer configuration, both ends must agree on it (e.g., `RttHead`, `RttChecksum`,
/// `RttTail` from [ww_link]).
pub struct StreamTx<'a, S, H: Head, C, T> {
    framer: ww_framer::Tx<'a, H, C, T>,
    sink: S,
}

impl<'a, S: StreamSink, H: Head<UserKind = u8>, C: Checksum, T: Tail> StreamTx<'a, S, H, C, T> {
    /// `chunk_buf` is the longest chunk written to the sink at once, it must fit the longest
    /// message together with its head, checksum and tail: `max_message_len + `[stream_overhead].
    pub fn new(sink: S, chunk_buf: &'a mut [u8]) -> Self {
        StreamTx {
            framer: ww_framer::Tx::new(chunk_buf),
            sink,
        }
    }

    pub fn sink_mut(&mut self) -> &mut S {
        &mut self.sink
    }

    /// Returns false if there was nothing to send.
    async fn send_chunk(&mut self) -> Result<bool, FramedError<S::Error>> {
        self.send(None).await
    }

    /// What the framer holds, or `bytes` outside it: the one place the sink is written, so that its future is
    /// instantiated once.
    async fn send(&mut self, bytes: Option<&[u8]>) -> Result<bool, FramedError<S::Error>> {
        let chunk = match bytes {
            Some(bytes) => bytes,
            None => {
                let len = self.framer.flush();
                if len == 0 {
                    return Ok(false);
                }
                &self.framer.buf()[..len]
            }
        };
        self.sink
            .write_all(chunk)
            .await
            .map_err(FramedError::Transport)?;
        Ok(true)
    }
}

impl<S: StreamSink, H: Head<UserKind = u8>, C: Checksum, T: Tail> MessageTx
    for StreamTx<'_, S, H, C, T>
{
    type Error = FramedError<S::Error>;
    type Key = ();
    type PeerState = ();

    async fn write_message(
        &mut self,
        kind: u8,
        _priority: Priority,
        message: &[u8],
    ) -> Result<(), Self::Error> {
        loop {
            match self.framer.write_full(kind, message) {
                Ok(true) => return Ok(()),
                Ok(false) => {
                    // does not fit into what is left of the chunk: send and retry into an empty one
                    if !self.send_chunk().await? {
                        return Err(FramedError::Framing);
                    }
                }
                Err(()) => return Err(FramedError::Framing),
            }
        }
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.send_chunk().await.map(|_| ())
    }

    fn reset(&mut self) {
        self.framer.reset();
    }

    fn new_session(&mut self) {
        self.framer.new_session();
    }

    fn switch_to(&mut self, _to: (), _state: ()) {}

    /// In the stream's frozen frame ([ww_link::hello::rtt]), after what the framer holds, outside it.
    async fn write_hello(&mut self, hello: &Hello) -> Result<(), Self::Error> {
        self.send_chunk().await?;
        self.send(Some(&ww_link::hello::rtt::frame(hello)))
            .await
            .map(|_| ())
    }
}

/// [MessageRx] over a [StreamSource], cutting messages out of a byte stream with [ww_framer].
/// Bytes are read directly into the framer's buffer, without an extra copy.
///
/// Every read is scanned for the host's hello in the stream's frozen frame ([ww_link::hello::rtt::Scanner]) before
/// the framer sees it, so a host whose framer is of another generation is still understood: the hello is the next
/// message, the framer drops what it held, and what follows the hello is scanned again.
pub struct StreamRx<'a, S, H: Head, C, T> {
    framer: ww_framer::FramedRx<'a, H, C, T>,
    source: S,
    max_message_len: usize,
    assembly_len: usize,
    /// A message is ready and not consumed yet
    ready: bool,
    /// The ready message is a hello found outside the framer: its payload
    hello: Option<[u8; HELLO_LEN]>,
    /// Bytes after a hello, at the start of the staging area, not scanned yet
    pending: usize,
    scanner: ww_link::hello::rtt::Scanner,
}

impl<'a, S: StreamSource, H: Head<UserKind = u8>, C: Checksum, T: Tail> StreamRx<'a, S, H, C, T> {
    /// `assembly_buf` must hold one maximum message together with its head, checksum and tail,
    /// `assembly_buf.len() - `[stream_overhead] is reported to the host as the maximum message length.
    pub fn new(source: S, assembly_buf: &'a mut [u8]) -> Self {
        let max_message_len = assembly_buf
            .len()
            .saturating_sub(stream_overhead::<H, C, T>());
        debug_assert!(max_message_len > 0);
        let assembly_len = assembly_buf.len();
        StreamRx {
            framer: ww_framer::FramedRx::new(assembly_buf),
            source,
            max_message_len,
            assembly_len,
            ready: false,
            hello: None,
            pending: 0,
            scanner: ww_link::hello::rtt::Scanner::new(ww_link::Role::Host),
        }
    }

    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }
}

impl<S: StreamSource, H: Head<UserKind = u8>, C: Checksum, T: Tail> MessageRx
    for StreamRx<'_, S, H, C, T>
{
    type Error = RxError<S::Error>;
    type Key = ();

    async fn wait_message(&mut self) -> Result<(), Self::Error> {
        loop {
            if self.ready {
                return Ok(());
            }
            // Consumes the previous message (if any) and tries to cut the next one out of what is
            // already staged (a read can end anywhere in a message), before reading more.
            self.framer.reassemble();
            if self.framer.message().is_some() {
                self.ready = true;
                return Ok(());
            }
            if self.framer.free() == 0 {
                // only possible if the host sent a message larger than advertised
                warn!("rx assembly buffer overflow, dropping partial message");
                self.framer.reset();
                self.pending = 0;
            }
            let len = if self.pending > 0 {
                core::mem::take(&mut self.pending)
            } else {
                let buf = self.framer.staging_buf();
                self.source.read(buf).await.map_err(RxError::Transport)?
            };
            if let Some((hello, end)) = self.scanner.scan(&self.framer.staging_buf()[..len]) {
                // a new session: the framer drops what it held, what follows the hello is scanned next
                let start = self.assembly_len - self.framer.free();
                self.framer.reset();
                self.framer
                    .staging_buf()
                    .copy_within(start + end..start + len, 0);
                self.pending = len - end;
                self.hello = Some(hello.to_bytes());
                self.ready = true;
                return Ok(());
            }
            // cannot fail, buf was taken from the free area
            _ = self.framer.commit_staged(len);
        }
    }

    fn message(&self) -> Option<((), u8, &[u8])> {
        match (&self.hello, self.ready) {
            (Some(hello), true) => Some(((), Kind::Hello as u8, hello)),
            (None, true) => self
                .framer
                .message()
                .map(|(kind, message)| ((), kind, message)),
            _ => None,
        }
    }

    fn consume(&mut self) {
        self.ready = false;
        self.hello = None;
    }

    async fn wait_connected(&mut self) {
        self.source.wait_connected().await
    }

    fn reset(&mut self) {
        self.framer.reset();
        self.ready = false;
        self.hello = None;
        self.pending = 0;
        self.scanner.reset();
    }

    fn max_message_len(&self) -> usize {
        self.max_message_len
    }
}
