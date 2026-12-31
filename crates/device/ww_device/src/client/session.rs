//! What a client does with messages and time, without IO: the part every front end shares.

use wire_weaver::shrink_wrap::{self, BufWriter, SerializeShrinkWrap};
use ww_client_core::{
    Answer, Arrays, LinkRx, LinkTx, Queued, Received, Refused, Requests, SeqNumbers, Span, Time,
    Timed, Transmit, earliest, same_line,
};
use ww_client_server::ResourceIndex;
use ww_client_server::builder::{PlainKind, RequestWriter};
use ww_client_server::request::RequestForm;
use ww_client_server::util::{Reply, RoutedKind, read_queued, read_reply, read_routed};
use ww_client_server::ww_si::{Bytes, Micros, Millis};
use ww_link::payload::DeviceBrief;
use ww_link::{DisconnectReason, FullVersion, Kind, LinkSetup, Role, WireVersion, payload};

use super::error::{DisconnectCause, Failure};
use crate::Priority;
use crate::fmt::{debug, warn};

/// The largest request number: three bytes on the wire, as the PC client's.
const SEQ_MAX: u32 = (1 << 21) - 1;

/// Whom a client expects at the other end, and its timeouts.
///
/// The generated `link_config` makes one with the API's versions.
#[derive(Copy, Clone, Debug)]
pub struct LinkConfig {
    version: FullVersion<'static>,
    wire: WireVersion,
    token: fn() -> u64,
    setup_timeout: Millis<u32>,
    call_timeout: Millis<u32>,
}

impl LinkConfig {
    /// A client of the API `version`, of the wire version `wire`.
    ///
    /// `token` returns 64 random bits, other ones for each connection and also after a reset: they tell a new link
    /// from what is left of the one before.
    pub const fn new(version: FullVersion<'static>, wire: WireVersion, token: fn() -> u64) -> Self {
        Self {
            version,
            wire,
            token,
            setup_timeout: Millis::new(1000),
            call_timeout: Millis::new(1000),
        }
    }

    pub(super) const fn call_timeout(&self) -> Millis<u32> {
        self.call_timeout
    }

    /// How long a device has to answer the hello and to set the link up: 1 s unless changed.
    #[must_use]
    pub const fn with_setup_timeout(mut self, timeout: Millis<u32>) -> Self {
        self.setup_timeout = timeout;
        self
    }

    /// How long a call takes at most, from sending it to its answer: 1 s unless changed.
    #[must_use]
    pub const fn with_call_timeout(mut self, timeout: Millis<u32>) -> Self {
        self.call_timeout = timeout;
        self
    }
}

/// What is known of the device since link setup.
#[derive(Copy, Clone, Debug)]
pub(super) struct Device {
    wire: WireVersion,
    /// The longest message both sides take.
    pub(super) message_len_max: u32,
    accumulation: Micros<u16>,
}

impl Device {
    /// Whether it has an item of the wire version `since`.
    pub(super) fn check(&self, since: Option<WireVersion>) -> Result<(), Failure> {
        match since {
            Some(since) if since > self.wire => Err(Failure::NotInRevision { since }),
            _ => Ok(()),
        }
    }
}

/// What a received message was.
#[derive(Debug)]
pub(super) enum Event<W> {
    /// Nothing for the caller.
    Nothing,
    /// The message is the answer somebody waits for: [super::answer::returned] reads it.
    Answer(W),
}

/// What a call sends, without its types: a client links the code that sends it once, not once per method.
pub(super) struct Request<'a> {
    pub(super) form: RequestForm,
    pub(super) path: &'a [ResourceIndex],
    /// The wire version its item is in the API from.
    pub(super) since: Option<WireVersion>,
    pub(super) args: &'a dyn WriteArgs,
}

/// The arguments of a call or the value of a write.
pub(super) trait WriteArgs {
    /// Writes them as the root of the data: their length is that of the message.
    fn write(&self, wr: &mut BufWriter<'_>) -> Result<(), shrink_wrap::Error>;
}

impl<T: SerializeShrinkWrap> WriteArgs for T {
    fn write(&self, wr: &mut BufWriter<'_>) -> Result<(), shrink_wrap::Error> {
        self.ser_shrink_wrap(wr)
    }
}

/// A serialized request, at the start of the scratch buffer.
#[derive(Copy, Clone, Debug)]
pub(super) struct Prepared {
    pub(super) seq: u32,
    pub(super) len: usize,
}

/// The link and the requests of one client: `W` is who waits for an answer, `SLOTS` how many can.
pub(super) struct Session<W, const SLOTS: usize> {
    config: LinkConfig,
    /// The longest message the client's buffers take.
    message_len_max: u32,
    rx: LinkRx<u64>,
    tx: LinkTx<u64>,
    requests: Requests<u64, W, Arrays<SLOTS>>,
    numbers: SeqNumbers,
    device: Option<Device>,
    /// When link setup has to be done.
    setup_by: Option<u64>,
}

impl<W, const SLOTS: usize> Session<W, SLOTS> {
    pub(super) fn new(config: LinkConfig, message_len_max: usize) -> Self {
        Self {
            config,
            message_len_max: u32::try_from(message_len_max).unwrap_or(u32::MAX),
            rx: LinkRx::new(),
            tx: LinkTx::new(),
            requests: Requests::default(),
            numbers: SeqNumbers::new(),
            device: None,
            setup_by: None,
        }
    }

    pub(super) const fn call_timeout(&self) -> Millis<u32> {
        self.config.call_timeout
    }

    /// Answers so far that nobody waited for.
    pub(super) const fn unwaited(&self) -> u32 {
        self.requests.unwaited()
    }

    pub(super) const fn is_up(&self) -> bool {
        self.rx.is_up()
    }

    /// Starts link setup: [Self::poll_transmit] has the hello.
    pub(super) fn start(&mut self, now: u64) {
        let token = (self.config.token)();
        let timeout = Span::from_millis(self.config.setup_timeout);
        self.stop();
        self.setup_by = Some(now.after(timeout));
        self.tx.start(now, token, timeout);
        self.rx.start(now, token);
    }

    /// The link is gone, and with it every request. A disconnect that waits is still sent.
    pub(super) fn stop(&mut self) {
        self.rx.stop();
        self.device = None;
        self.setup_by = None;
        while self.requests.pop().is_some() {}
        while self.requests.pop_late().is_some() {}
    }

    /// Ends the link and tells the device.
    pub(super) fn disconnect(&mut self, reason: DisconnectReason) {
        self.tx.disconnect(reason);
        self.stop();
    }

    /// The link is lost: nothing more is sent.
    pub(super) fn lost(&mut self, cause: DisconnectCause) -> Failure {
        self.tx.stop();
        self.stop();
        Failure::Disconnected(cause)
    }

    /// Reads one message, as the framer gave it.
    pub(super) fn handle(
        &mut self,
        now: u64,
        kind: u8,
        message: &[u8],
    ) -> Result<Event<W>, Failure> {
        let config = &self.config;
        let ours = config.wire;
        let message_len_max = self.message_len_max;
        let received = self
            .rx
            .handle(now, kind, message, |info: &DeviceBrief<'_>| {
                match info.user_api_wire {
                    Some(wire)
                        if same_line(&config.version, ours, &info.user_api_version, Some(wire)) =>
                    {
                        Ok(Device {
                            wire,
                            message_len_max: info.dev_max_message_len.min(message_len_max),
                            accumulation: Micros::new(info.packet_accumulation_time_us),
                        })
                    }
                    theirs => Err(theirs),
                }
            });
        match received {
            Ok(Received::Data(event)) => return Ok(self.answer(event)),
            Ok(Received::DeviceInfo(device)) => {
                if self.tx.device_info(device.accumulation) {
                    self.device = Some(device);
                }
            }
            Ok(Received::SessionRestarted) => {
                if self.tx.greet_again(now) {
                    debug!("an older hello restarted the device's session, greeting it again");
                }
            }
            Ok(Received::LinkReady) => {
                if self.tx.link_ready(now) {
                    self.setup_by = None;
                }
            }
            Ok(Received::Alive | Received::Loopback { .. }) => {}
            Ok(Received::Dropped(dropped)) if dropped.is_routine() => {
                debug!("dropped: {:?}", dropped);
            }
            Ok(Received::Dropped(dropped)) => warn!("dropped: {:?}", dropped),
            Ok(Received::Disconnected(reason)) => {
                let theirs = self.device.map(|device| device.wire);
                let is_refused =
                    !self.rx.is_up() && reason == DisconnectReason::IncompatibleVersion;
                let lost = self.lost(DisconnectCause::Device(reason));
                return Err(if is_refused {
                    Failure::Incompatible { ours, theirs }
                } else {
                    lost
                });
            }
            Err(refused) => return Err(self.refuse(refused)),
        }
        Ok(Event::Nothing)
    }

    /// Ends a link that can't go on.
    fn refuse(&mut self, refused: Refused<Option<WireVersion>>) -> Failure {
        let ours = self.config.wire;
        let failure = match refused {
            Refused::Incompatible(theirs) => {
                self.disconnect(DisconnectReason::IncompatibleVersion);
                return Failure::Incompatible { ours, theirs };
            }
            Refused::Generation(mismatch) => Failure::Generation(mismatch),
            // too old or too new to say its wire version
            Refused::BeforeHello(_) | Refused::UnknownFormat(_) => {
                Failure::Incompatible { ours, theirs: None }
            }
            Refused::Malformed(e) => {
                warn!("too many malformed messages: {:?}", e);
                Failure::Malformed
            }
        };
        self.tx.stop();
        self.stop();
        failure
    }

    /// Finds who waits for `event`.
    fn answer(&mut self, event: &[u8]) -> Event<W> {
        let seq = match read_reply(event) {
            Ok((_, Reply::Other)) => {
                if let Some((seq, wait)) = read_queued(event)
                    && !matches!(
                        self.requests.queued(seq, Span::from_millis(wait)),
                        Queued::For(_)
                    )
                {
                    debug!("request {} is queued, nobody waits for it", seq);
                }
                return Event::Nothing;
            }
            Ok((seq, _)) => seq,
            Err(e) => {
                warn!("dropped a malformed event: {:?}", e);
                return Event::Nothing;
            }
        };
        match self.requests.answer(seq) {
            Answer::For(waiter) => Event::Answer(waiter),
            Answer::Late => {
                debug!("dropped the late answer to {}", seq);
                Event::Nothing
            }
            Answer::Unknown => {
                debug!("dropped an answer to {}, never asked", seq);
                Event::Nothing
            }
        }
    }

    /// Who waits for the open of a stream or a sink that `event` answers with a sideband: what a handler can do. The event
    /// is for the route too. Apart from [Self::answer], so that only a client with routes links this.
    pub(super) fn sideband_answer(&mut self, event: &[u8]) -> Option<W> {
        let Ok((seq, Reply::Other)) = read_reply(event) else {
            return None;
        };
        if seq == 0 || read_routed(event)?.kind != RoutedKind::Sideband {
            return None;
        }
        match self.requests.answer(seq) {
            Answer::For(waiter) => Some(waiter),
            Answer::Late | Answer::Unknown => None,
        }
    }

    /// Does what the link has due at `now`.
    pub(super) fn handle_timeout(&mut self, now: u64) -> Result<(), Failure> {
        if self.rx.is_peer_lost(now) {
            return Err(self.lost(DisconnectCause::Silent));
        }
        if self.setup_by.is_some_and(|by| by.is_due(now)) {
            self.tx.stop();
            self.stop();
            return Err(Failure::Timeout);
        }
        match self.tx.handle_timeout(now) {
            Ok(Timed::HelloAgain { late: Some(late) }) => {
                warn!("no answer to the hello for {} us", late);
                Ok(())
            }
            Ok(_) => Ok(()),
            Err(_) => {
                self.stop();
                Err(Failure::Timeout)
            }
        }
    }

    /// Who waited for a request that timed out by `now`; call it until `None`.
    pub(super) fn expire(&mut self, now: u64) -> Option<W> {
        while self.requests.release(now).is_some() {}
        Some(self.requests.expire(now)?.waiter)
    }

    /// Whether a request for an item of the wire version `since` can go out.
    pub(super) fn check(&self, since: Option<WireVersion>) -> Result<(), Failure> {
        self.device().ok_or(Failure::NotConnected)?.check(since)
    }

    /// The device, once the link is up.
    pub(super) fn device(&self) -> Option<Device> {
        self.device.filter(|_| self.is_up())
    }

    /// A free request number. It is in use once [Self::sent] says so.
    pub(super) fn number(&mut self, now: u64) -> Option<u32> {
        self.requests.next_seq(now, &mut self.numbers, SEQ_MAX)
    }

    /// Writes a request into `scratch` under a number of its own. It is sent once [Self::sent] says so.
    pub(super) fn prepare(
        &mut self,
        now: u64,
        request: &Request<'_>,
        scratch: &mut [u8],
    ) -> Result<Prepared, Failure> {
        let seq = self.number(now).ok_or(Failure::NoFreeSlot)?;
        let max = self
            .device
            .map_or(self.message_len_max, |device| device.message_len_max);
        let len = write_request(scratch, seq, request, max)?;
        Ok(Prepared { seq, len })
    }

    /// The request `seq` goes out now: `waiter` waits `timeout` for its answer.
    pub(super) fn sent(
        &mut self,
        now: u64,
        seq: u32,
        timeout: u32,
        waiter: W,
    ) -> Result<(), Failure> {
        match self.requests.insert(now, seq, timeout, waiter) {
            Ok(_) => Ok(()),
            Err(_) => Err(Failure::NoFreeSlot),
        }
    }

    /// A request was written: its frame goes out now, and puts off the next ping.
    pub(super) fn flush(&mut self, now: u64) {
        self.tx.flush(now);
    }

    /// What to write next, until `None`.
    pub(super) fn poll_transmit(&mut self) -> Option<Transmit> {
        self.tx.poll_transmit()
    }

    /// The kind and the bytes of a link message, `None` for a step that has none: a hello goes outside the framer.
    pub(super) fn link_message<'s>(
        &self,
        step: Transmit,
        scratch: &'s mut [u8],
    ) -> Option<(u8, &'s [u8])> {
        // not through [ww_link::Message], which links the writer of every kind
        let encoded = match step {
            Transmit::Nop => Ok((Kind::Nop, &[][..])),
            Transmit::Ping => Ok((Kind::Ping, &[][..])),
            Transmit::Disconnect(reason) => payload::write_disconnect(Role::Host, reason, scratch)
                .map(|bytes| (Kind::Disconnect, bytes)),
            Transmit::LinkSetup { token } => {
                let setup = LinkSetup {
                    host_user_version: self.config.version,
                    host_max_message_len: self.message_len_max,
                    token,
                    client_meta: None,
                    host_user_wire: Some(self.config.wire),
                    host_model_wire: Some(ww_client_server::WIRE_VERSION),
                };
                payload::write_link_setup(&setup, scratch).map(|bytes| (Kind::LinkSetup, bytes))
            }
            Transmit::Hello(_) | Transmit::Flush => return None,
        };
        match encoded {
            Ok((kind, bytes)) => Some((kind as u8, bytes)),
            Err(e) => {
                warn!("a link message doesn't fit the buffer: {:?}", e);
                None
            }
        }
    }
}

/// What only the async client needs: its requests are given up while others go on.
impl<W, const SLOTS: usize> Session<W, SLOTS> {
    /// The longest message the client can receive, from the next link setup on.
    pub(super) fn set_message_len_max(&mut self, len: usize) {
        self.message_len_max = u32::try_from(len).unwrap_or(u32::MAX);
    }

    /// How many requests wait for an answer.
    pub(super) fn in_flight(&self) -> usize {
        self.requests.iter().count()
    }

    /// Every request that waits, with when its time is over.
    pub(super) fn deadlines(&self) -> impl Iterator<Item = (u64, &W)> {
        self.requests.deadlines()
    }

    /// Gives up every request whose waiter is gone: its number is held back.
    pub(super) fn abandon(&mut self, now: u64, is_gone: impl Fn(&W) -> bool) {
        while let Some(seq) = {
            let mut gone = self.requests.iter().filter(|(_, waiter)| is_gone(waiter));
            gone.next().map(|(seq, _)| seq)
        } {
            self.requests.abandon(now, seq);
        }
    }

    /// When to call [Self::handle_timeout] and [Self::expire] at the latest.
    pub(super) fn poll_timeout(&self) -> Option<u64> {
        let link = earliest(self.rx.poll_timeout(), self.tx.poll_timeout());
        earliest(earliest(link, self.setup_by), self.requests.poll_timeout())
    }
}

/// Writes the number `seq` so that it ends where `buf` does, and gives its first byte; `None` when it doesn't fit.
pub(super) fn write_seq(buf: &mut [u8], seq: u32) -> Option<usize> {
    let mut bytes = [0; 5];
    let mut wr = BufWriter::new(&mut bytes);
    wr.write_uvlq32(seq).ok()?;
    let seq = wr.finish_and_take().ok()?;
    let start = buf.len().checked_sub(seq.len())?;
    buf.get_mut(start..)?.copy_from_slice(seq);
    Some(start)
}

/// Writes a request with the number `seq` into `buf` and gives its length, at most `max`, what both sides take.
pub(super) fn write_request(
    buf: &mut [u8],
    seq: u32,
    request: &Request<'_>,
    max: u32,
) -> Result<usize, Failure> {
    let kind = match request.form {
        RequestForm::Write => PlainKind::Write(&[]),
        RequestForm::Commit => PlainKind::Commit,
        RequestForm::Read | RequestForm::ReadIndices => PlainKind::Read,
        // the generator makes no others
        _ => PlainKind::Call(&[]),
    };
    let written = RequestWriter::new(buf, seq, Priority::NORMAL, request.path, kind).and_then(
        |mut writer| {
            request.args.write(writer.data())?;
            Ok(writer.finish()?.len())
        },
    );
    match written {
        Ok(len) => match u32::try_from(len) {
            Ok(long) if long > max => Err(Failure::TooLong {
                len: Some(Bytes::new(long)),
                max: Bytes::new(max),
            }),
            _ => Ok(len),
        },
        Err(
            e @ (shrink_wrap::Error::SubtypeOutOfRange | shrink_wrap::Error::EnumVariantDisabled),
        ) => {
            warn!("an argument can't be sent: {:?}", e);
            Err(Failure::Malformed)
        }
        Err(_) => Err(Failure::TooLong {
            len: None,
            max: Bytes::new(max),
        }),
    }
}

#[cfg(test)]
mod tests;
