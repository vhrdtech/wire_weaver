//! The client without async: a call sends its request, runs the loop until the answer is there and returns it.
//!
//! The buffers are a [Buffers] of the function that calls, the line is any blocking
//! [PacketSink] that is a [PacketSource] too, for example a serial line
//! ([uart::blocking_line](crate::uart::blocking_line)). The generated client has a method per call:
//!
//! ```ignore
//! let mut buffers = Buffers::<{ main_mcu::MESSAGE_LEN }>::new();
//! let mut main = MainMcu::connect(line, &clock, main_mcu::link_config(boot_token), &mut buffers)?;
//! let info = main.info().blocking_call()?;
//! ```
//!
//! # What a call borrows
//!
//! An answer is decoded in the receive buffer: a returned value with a lifetime, and an error with a text, live until
//! the next call. A value without a lifetime is a copy.
//!
//! # Between calls
//!
//! Nothing runs, so nothing keeps the link alive. A device ends a link that is silent for 10 s; a caller that pauses
//! longer calls [Client::poll] at least every 3 s, or [Client::reconnect] after the pause.
//!
//! # A lost answer
//!
//! Nothing is sent twice. A request or answer that is lost ends the call with [CallError::Timeout], and the caller
//! decides whether to ask again. An answer that comes after that is dropped, never taken for the next call's.

use core::convert::Infallible;
use core::marker::PhantomData;

use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
use ww_client_core::{Span, Transmit};
use ww_client_server::ResourceIndex;
use ww_client_server::request::RequestInfo;
use ww_client_server::ww_si::Millis;
use ww_framer::traits::Head;
use ww_link::hello::HELLO_FRAME_MAX;
use ww_link::{DisconnectReason, Framing, Hello, Kind, OutOfBand, WireVersion};

use super::answer::{Returned, decode, returned};
#[cfg(feature = "arming")]
use super::arming::ArmingCall;
use super::error::Failure;
use super::session::{Event, Prepared, Request, Session};
use super::{CallError, DisconnectCause, LINK_MESSAGE_LEN_MAX, LinkConfig};
use crate::blocking::{LimitWait, PacketSink};
use crate::fmt::{debug, warn};
use crate::transport::{RxFramer, TxFramer};
use crate::{FrameMeta, Instant, Priority, RxBuffer};
#[cfg(feature = "lifecycle")]
use ww_client_server::hold::HoldOp;

/// Messages taken from the line before a call is sent, so that a device that never stops can't hold it up.
const PENDING_MAX: usize = 16;

/// Blocking client's packet source: hands out a received packet and never waits for one.
pub trait PacketSource {
    /// Why the driver failed: the link is taken down.
    type Error;

    /// The next packet, copied into `buf`, and its length; `None` when there is none now.
    ///
    /// `buf` is as long as [Buffers]' `FRAME_LEN`; a longer packet is dropped.
    fn read_packet(&mut self, buf: &mut [u8]) -> Result<Option<usize>, Self::Error>;
}

/// A medium of the blocking client: a sink and a source of packets. Implemented for everything that is both.
///
/// The framer's head has to be in the packet, as on every medium but CAN.
pub trait Line: PacketSink<Framing: Framing<Head: Head<OutOfBand = ()>>> + PacketSource {}

impl<L> Line for L where L: PacketSink<Framing: Framing<Head: Head<OutOfBand = ()>>> + PacketSource {}

/// A [Line] of a sink and a source that are apart.
#[derive(Clone, Debug)]
pub struct Duplex<S, R> {
    /// Where packets go out.
    pub sink: S,
    /// Where they come from.
    pub source: R,
}

impl<S: PacketSink, R> PacketSink for Duplex<S, R> {
    type Error = S::Error;
    type Framing = S::Framing;

    const USES_PRIORITY: bool = S::USES_PRIORITY;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), S::Error> {
        self.sink.write_packet(packet)
    }

    fn write_frame(
        &mut self,
        frame: &[u8],
        meta: FrameMeta<OutOfBand<S::Framing>>,
    ) -> Result<(), S::Error> {
        self.sink.write_frame(frame, meta)
    }

    const WHOLE_MESSAGES: bool = S::WHOLE_MESSAGES;

    fn write_message(&mut self, kind: u8, message: &[u8]) -> Result<bool, S::Error> {
        self.sink.write_message(kind, message)
    }
}

impl<S: LimitWait, R> LimitWait for Duplex<S, R> {
    fn limit_wait(&mut self, until: Option<Instant>) {
        self.sink.limit_wait(until);
    }

    fn now(&self) -> Option<Instant> {
        self.sink.now()
    }
}

impl<S, R: PacketSource> PacketSource for Duplex<S, R> {
    type Error = R::Error;

    fn read_packet(&mut self, buf: &mut [u8]) -> Result<Option<usize>, R::Error> {
        self.source.read_packet(buf)
    }
}

/// The time of the blocking client.
pub trait Clock {
    /// Now, from a clock that never goes back.
    fn now(&self) -> Instant;

    /// Called over and over while a call waits and nothing arrived: a place to feed a watchdog or to sleep until the
    /// next interrupt. It returns at once by default. A timeout is noticed only after it returns.
    fn idle(&self) {}
}

impl<C: Clock> Clock for &C {
    fn now(&self) -> Instant {
        C::now(self)
    }

    fn idle(&self) {
        C::idle(self);
    }
}

/// The memory of a client, on the stack of the function that calls or in a `static`.
///
/// - `MESSAGE_LEN`: the longest request and answer, at least [LINK_MESSAGE_LEN_MAX]. The generated module has it for
///   its API.
/// - `FRAME_LEN`: the longest packet either way. A device must not send longer ones.
///
/// Takes `2 * (MESSAGE_LEN + FRAME_LEN)` bytes.
pub struct Buffers<const MESSAGE_LEN: usize, const FRAME_LEN: usize = 64> {
    /// Packets are reassembled into messages here.
    rx: RxBuffer<FRAME_LEN, MESSAGE_LEN>,
    /// The frame that is sent.
    tx: [u8; FRAME_LEN],
    /// The request that is sent.
    scratch: [u8; MESSAGE_LEN],
}

impl<const MESSAGE_LEN: usize, const FRAME_LEN: usize> Buffers<MESSAGE_LEN, FRAME_LEN> {
    /// Empty buffers.
    pub const fn new() -> Self {
        const {
            assert!(
                MESSAGE_LEN >= LINK_MESSAGE_LEN_MAX,
                "the buffers of a client hold the messages of link setup"
            );
            assert!(
                FRAME_LEN >= HELLO_FRAME_MAX + 8,
                "a frame holds its prefix and a hello"
            );
        }
        Self {
            rx: RxBuffer::new(),
            tx: [0; FRAME_LEN],
            scratch: [0; MESSAGE_LEN],
        }
    }
}

impl<const MESSAGE_LEN: usize, const FRAME_LEN: usize> Default for Buffers<MESSAGE_LEN, FRAME_LEN> {
    fn default() -> Self {
        Self::new()
    }
}

/// The loop under a generated blocking client: one link over the line `L`, one call at a time.
pub struct Client<'b, L: Line, C> {
    // apart from the rest, for an answer borrows it while the call is over
    rx: RxFramer<'b, L::Framing>,
    port: Port<'b, L, C>,
    frame_len: usize,
}

/// Everything but the received message.
struct Port<'b, L: Line, C> {
    out: Out<'b, L>,
    session: Session<(), 1>,
    clock: C,
    /// The request of a prepared call, link messages otherwise.
    scratch: &'b mut [u8],
}

/// The line and the frame being filled.
struct Out<'b, L: Line> {
    line: L,
    framer: TxFramer<'b, L::Framing>,
}

/// What one round of the loop did.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Step {
    /// Nothing arrived.
    Idle,
    /// Something did.
    Received,
    /// The answer: it is the message ready in the framer.
    Answered,
}

impl<'b, L: Line, C: Clock> Client<'b, L, C> {
    /// A client without a link: [Self::reconnect] sets one up.
    pub fn new<const MESSAGE_LEN: usize, const FRAME_LEN: usize>(
        line: L,
        clock: C,
        config: LinkConfig,
        buffers: &'b mut Buffers<MESSAGE_LEN, FRAME_LEN>,
    ) -> Self {
        Self {
            rx: RxFramer::<L::Framing>::new(buffers.rx.assembly_buf(FRAME_LEN)),
            port: Port {
                out: Out {
                    line,
                    framer: TxFramer::<L::Framing>::new(&mut buffers.tx),
                },
                session: Session::new(config, MESSAGE_LEN),
                clock,
                scratch: &mut buffers.scratch,
            },
            frame_len: FRAME_LEN,
        }
    }

    /// Sets the link up, a new one when there is one already.
    ///
    /// # Errors
    ///
    /// [CallError::Timeout] when no device answers, [CallError::Incompatible] or [CallError::Generation] when the
    /// one that does is of another version, [CallError::Disconnected] when the line fails.
    pub fn reconnect(&mut self) -> Result<(), CallError<'static, Infallible>> {
        self.rx.reset();
        self.port.out.framer.new_session();
        self.port.session.start(self.port.now());
        self.port.transmit()?;
        while !self.port.session.is_up() {
            if self.step()? == Step::Idle {
                self.port.clock.idle();
            }
        }
        Ok(())
    }

    /// Ends the link and tells the device. Every call fails with [CallError::NotConnected] until
    /// [Self::reconnect].
    pub fn disconnect(&mut self) {
        self.port
            .session
            .disconnect(DisconnectReason::RequestByUser);
        if let Err(e) = self.port.transmit() {
            debug!("the device was not told of the disconnect: {:?}", e);
        }
    }

    /// Keeps the link alive between calls: reads what arrived and sends a ping when one is due.
    ///
    /// # Errors
    ///
    /// [CallError::Disconnected] when the link ended, once; [CallError::NotConnected] without one.
    pub fn poll(&mut self) -> Result<(), CallError<'static, Infallible>> {
        self.settle()?;
        Ok(self.port.session.check(None)?)
    }

    /// Whether the link is up, as far as the last call or [Self::poll] knows.
    pub fn is_connected(&self) -> bool {
        self.port.session.is_up()
    }

    /// Answers so far that nobody waited for: late ones, and events nobody asked for.
    pub fn unwaited(&self) -> u32 {
        self.port.session.unwaited()
    }

    /// The line, e.g. to read its driver's error counters.
    pub fn line_mut(&mut self) -> &mut L {
        &mut self.port.out.line
    }

    /// Prepares the request `R` to `path`, whose item exists since the wire version `since` of the API. Nothing is
    /// sent before [Call::blocking_call].
    ///
    /// The methods of a generated client call this.
    pub fn request<R: RequestInfo>(
        &mut self,
        path: &[ResourceIndex],
        since: Option<WireVersion>,
        args: &R::Args<'_>,
    ) -> Call<'_, 'b, R, L, C> {
        let prepared = self.prepare(&Request {
            form: R::FORM,
            path,
            since,
            args,
        });
        let timeout = self.port.session.call_timeout();
        Call {
            client: self,
            prepared,
            timeout,
            request: PhantomData,
        }
    }

    /// Writes a request into the scratch buffer.
    #[inline(never)]
    fn prepare(&mut self, request: &Request<'_>) -> Result<Prepared, Failure> {
        self.settle()?;
        let port = &mut self.port;
        port.session.check(request.since)?;
        let now = port.now();
        port.session.prepare(now, request, port.scratch)
    }

    /// Sends a hold operation and runs the loop until its answer is there; `timeout` in place of the call timeout.
    #[cfg(feature = "lifecycle")]
    pub(super) fn hold_exchange(
        &mut self,
        path: &[ResourceIndex],
        op: &HoldOp<'_>,
        timeout: Option<Millis<u32>>,
    ) -> Result<Returned<'_>, Failure> {
        let timeout = timeout.unwrap_or(self.port.session.call_timeout());
        let prepared =
            self.prepare_with(|buf, seq, max| super::hold::write_request(buf, seq, path, op, max));
        self.call(prepared, timeout)
    }

    /// Sends a call of the trait `Arming` and runs the loop until its answer is there; `timeout` in place of the call
    /// timeout.
    #[cfg(feature = "arming")]
    pub(super) fn arming_exchange(
        &mut self,
        request: ArmingCall<'_>,
        timeout: Option<Millis<u32>>,
    ) -> Result<Returned<'_>, Failure> {
        let timeout = timeout.unwrap_or(self.port.session.call_timeout());
        let prepared = self.prepare_with(|buf, seq, max| request.write(buf, seq, max));
        self.call(prepared, timeout)
    }

    /// [Self::prepare] for a request of a hold or an arming, which `write` puts into the buffer: under the number and
    /// at most as long as it is told.
    #[cfg(feature = "safe-levels")]
    fn prepare_with(
        &mut self,
        write: impl FnOnce(&mut [u8], u32, u32) -> Result<usize, Failure>,
    ) -> Result<Prepared, Failure> {
        self.settle()?;
        let port = &mut self.port;
        port.session.check(None)?;
        let now = port.now();
        let seq = port.session.number(now).ok_or(Failure::NoFreeSlot)?;
        let device = port.session.device().ok_or(Failure::NotConnected)?;
        let len = write(port.scratch, seq, device.message_len_max)?;
        Ok(Prepared { seq, len })
    }

    /// Now, by the client's clock.
    #[cfg(feature = "safe-levels")]
    pub(super) fn time(&self) -> Instant {
        self.port.clock.now()
    }

    /// Takes in what arrived since the call before.
    fn settle(&mut self) -> Result<(), Failure> {
        for _ in 0..PENDING_MAX {
            if self.step()? == Step::Idle {
                break;
            }
        }
        Ok(())
    }

    /// Sends the prepared request, runs the loop until its answer is there and says what it is.
    #[inline(never)]
    fn call(
        &mut self,
        request: Result<Prepared, Failure>,
        timeout: Millis<u32>,
    ) -> Result<Returned<'_>, Failure> {
        self.run(request?, timeout)?;
        let event = self.rx.message().map_or(&[][..], |(_, message)| message);
        returned(event)
    }

    /// Sends the prepared request and runs the loop until its answer is the message ready in the framer.
    fn run(&mut self, request: Prepared, timeout: Millis<u32>) -> Result<(), Failure> {
        let now = self.port.now();
        self.port
            .session
            .sent(now, request.seq, Span::from_millis(timeout), ())?;
        self.port.write_request(now, request.len)?;
        loop {
            match self.step()? {
                Step::Answered => return Ok(()),
                Step::Received => {}
                Step::Idle => self.port.clock.idle(),
            }
        }
    }

    /// One round: the next message, from the packet before or a new one, then what is due.
    fn step(&mut self) -> Result<Step, Failure> {
        let now = self.port.now();
        let mut step = Step::Idle;
        let mut handled = Ok(Event::Nothing);
        self.rx.reassemble();
        if self.rx.message().is_none() {
            match self.receive() {
                Ok(None) => {}
                Ok(Some(hello)) => {
                    step = Step::Received;
                    if let Some(hello) = hello {
                        let kind = Kind::Hello as u8;
                        handled = self.port.session.handle(now, kind, &hello.to_bytes());
                    } else {
                        self.rx.reassemble();
                    }
                }
                Err(e) => return Err(e),
            }
        }
        if let Some((kind, message)) = self.rx.message() {
            step = Step::Received;
            handled = self.port.session.handle(now, kind, message);
        }
        if let Ok(Event::Answer(())) = handled {
            return Ok(Step::Answered);
        }
        // also after a refusal, which the device is told
        let advanced = self.port.advance(now);
        handled?;
        advanced?;
        Ok(step)
    }

    /// Stages the next packet of the line, if there is one. A hello comes outside the framer: it is given back.
    fn receive(&mut self) -> Result<Option<Option<Hello>>, Failure> {
        if self.rx.free() < self.frame_len {
            // only when the device sends a longer message than link setup allowed
            warn!("dropped a message longer than the receive buffer");
            self.rx.reset();
        }
        let free = self.rx.staging_buf();
        let len = free.len().min(self.frame_len);
        let Some(buf) = free.get_mut(..len) else {
            return Ok(None);
        };
        let len = match self.port.out.line.read_packet(buf) {
            Ok(Some(len)) => len,
            Ok(None) => return Ok(None),
            Err(_) => {
                warn!("the line failed to receive");
                return Err(self.port.session.lost(DisconnectCause::Line));
            }
        };
        if let Some(hello) = buf.get(..len).and_then(L::Framing::find_hello) {
            self.rx.restart(());
            return Ok(Some(Some(hello)));
        }
        // the frame's prefix is counted there; it fits, the driver was given no more
        if self.rx.commit_staged(len).is_err() {
            warn!("dropped a packet longer than its buffer");
        }
        Ok(Some(None))
    }
}

impl<L: Line, C: Clock> Port<'_, L, C> {
    fn now(&self) -> u64 {
        self.clock.now().as_micros()
    }

    /// Does what is due and sends what that gave.
    fn advance(&mut self, now: u64) -> Result<(), Failure> {
        let timed = self.session.handle_timeout(now);
        let expired = self.session.expire(now);
        self.transmit()?;
        timed?;
        match expired {
            Some(()) => Err(Failure::Timeout),
            None => Ok(()),
        }
    }

    /// Sends the request in the scratch buffer.
    fn write_request(&mut self, now: u64, len: usize) -> Result<(), Failure> {
        let request = self.scratch.get(..len).unwrap_or(&[]);
        let written = self.out.write(Kind::Data0 as u8, request);
        self.check(written)?;
        self.session.flush(now);
        self.transmit()
    }

    /// Sends what the link has to say.
    fn transmit(&mut self) -> Result<(), Failure> {
        while let Some(step) = self.session.poll_transmit() {
            let written = match step {
                Transmit::Flush => self.out.send_frame(),
                Transmit::Hello(hello) => self.out.write_hello(&hello),
                step => match self.session.link_message(step, self.scratch) {
                    Some((kind, message)) => self.out.write(kind, message),
                    None => Ok(()),
                },
            };
            self.check(written)?;
        }
        Ok(())
    }

    /// A line that can't send takes the link down.
    fn check(&mut self, written: Result<(), WriteFailed>) -> Result<(), Failure> {
        match written {
            Ok(()) => Ok(()),
            Err(WriteFailed) => {
                warn!("the line failed to send");
                Err(self.session.lost(DisconnectCause::Line))
            }
        }
    }
}

/// The line didn't take a frame.
struct WriteFailed;

impl<L: Line> Out<'_, L> {
    /// Writes a message into the frame, and every frame it fills to the line.
    fn write(&mut self, kind: u8, message: &[u8]) -> Result<(), WriteFailed> {
        loop {
            match self.framer.write(kind, message) {
                Ok(true) => return Ok(()),
                Ok(false) => self.send_frame()?,
                // a frame is long enough for a piece of any message: [Buffers::new]
                Err(()) => return Err(WriteFailed),
            }
        }
    }

    /// Writes a hello, in a frame of its own where the medium has one.
    fn write_hello(&mut self, hello: &Hello) -> Result<(), WriteFailed> {
        let mut buf = [0; HELLO_FRAME_MAX];
        let frame = L::Framing::hello_frame(hello, &mut buf).and_then(|len| buf.get(..len));
        match frame {
            Some(frame) => {
                self.send_frame()?;
                self.line.write_packet(frame).or(Err(WriteFailed))
            }
            None => {
                self.write(Kind::Hello as u8, &hello.to_bytes())?;
                self.send_frame()
            }
        }
    }

    /// Sends the frame, if there is anything in it.
    fn send_frame(&mut self) -> Result<(), WriteFailed> {
        let Some((len, out_of_band)) = self.framer.flush_frame() else {
            return Ok(());
        };
        let frame = self.framer.buf().get(..len).unwrap_or(&[]);
        let meta = FrameMeta {
            out_of_band,
            priority: Priority::NORMAL,
        };
        self.line.write_frame(frame, meta).or(Err(WriteFailed))
    }
}

/// A prepared call: [blocking_call](Self::blocking_call) sends it and returns its answer.
///
/// `R` describes the request; the client is borrowed until the call is over.
#[must_use = "nothing is sent before `blocking_call`"]
pub struct Call<'c, 'b, R, L: Line, C> {
    client: &'c mut Client<'b, L, C>,
    prepared: Result<Prepared, Failure>,
    timeout: Millis<u32>,
    request: PhantomData<fn() -> R>,
}

impl<'c, R: RequestInfo, L: Line, C: Clock> Call<'c, '_, R, L, C> {
    /// Waits this long for the answer, sending included, in place of the client's call timeout.
    ///
    /// A device that queues the request says how long it waits, which is added.
    pub fn with_timeout(mut self, timeout: Millis<u32>) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sends the request and waits for its answer. What it returns borrows the receive buffer until the next call.
    ///
    /// # Errors
    ///
    /// See [CallError].
    pub fn blocking_call(self) -> Result<R::Output<'c>, CallError<'c, R::Error<'c>, R::Detail>>
    where
        R::Detail: DeserializeShrinkWrap<'c>,
    {
        let returned = self.client.call(self.prepared, self.timeout)?;
        decode(returned, R::VALUE_IS_RESULT)
    }
}
