//! RTT under the [blocking server](crate::blocking::Server).

use core::time::Duration;

use rtt_target::{DownChannel, UpChannel};
use wire_weaver::shrink_wrap::BufWriter;
use ww_framer::traits::{Head, MessageKind};
use ww_link::hello::rtt::{self, Scanner};
use ww_link::{Role, RttHead};

use super::{RTT_OVERHEAD, RttError, RttFraming, write_some};
use crate::Instant;
use crate::blocking::{LimitWait, PacketSink};
use crate::fmt::warn;

/// How long a [BlockingRttSink] waits for a host to read. A probe that reads every few milliseconds is far within it.
pub const BLOCKING_WRITE_TIMEOUT: Duration = Duration::from_millis(50);

/// [PacketSink] over an RTT up channel. `N` gives the time.
///
/// Messages go into the channel's ring as they are, without a copy in between. A full ring makes a write wait for
/// the host, [BLOCKING_WRITE_TIMEOUT] at most; then it fails and the link goes down.
///
/// Use a channel in `NoBlockTrim` mode. `NoBlockSkip` needs a ring longer than the longest message.
pub struct BlockingRttSink<N> {
    channel: UpChannel,
    now: N,
    /// See [LimitWait::limit_wait].
    until: Option<Instant>,
}

impl<N: Fn() -> Instant> BlockingRttSink<N> {
    /// A sink that writes to `channel`; `now` is the server's clock.
    pub const fn new(channel: UpChannel, now: N) -> Self {
        BlockingRttSink {
            channel,
            now,
            until: None,
        }
    }

    /// Whether the host read all that was written.
    pub fn is_drained(&self) -> bool {
        self.channel.is_empty()
    }

    fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), RttError> {
        let mut full_since = None;
        loop {
            let written = write_some(&mut self.channel, bytes);
            bytes = &bytes[written..];
            if bytes.is_empty() {
                return Ok(());
            }
            let now = (self.now)();
            if written > 0 {
                full_since = None;
            }
            let since = *full_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= BLOCKING_WRITE_TIMEOUT
                || self.until.is_some_and(|until| until <= now)
            {
                warn!("rtt up channel is full, host is not reading");
                return Err(RttError::WriteTimeout);
            }
            core::hint::spin_loop();
        }
    }
}

impl<N: Fn() -> Instant> PacketSink for BlockingRttSink<N> {
    type Error = RttError;
    type Framing = RttFraming;

    const WHOLE_MESSAGES: bool = true;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), RttError> {
        self.write_all(packet)
    }

    fn write_message(&mut self, kind: u8, message: &[u8]) -> Result<bool, RttError> {
        let mut head = [0u8; RTT_OVERHEAD];
        let mut wr = BufWriter::new(&mut head);
        if RttHead::write(MessageKind::Full, kind, message.len(), &mut wr).is_err() {
            return Ok(false);
        }
        let Ok(head) = wr.finish() else {
            return Ok(false);
        };
        self.write_all(head)?;
        self.write_all(message)?;
        Ok(true)
    }
}

impl<N: Fn() -> Instant> LimitWait for BlockingRttSink<N> {
    fn limit_wait(&mut self, until: Option<Instant>) {
        self.until = until;
    }

    fn now(&self) -> Option<Instant> {
        Some((self.now)())
    }
}

/// The RTT channels of a firmware that uses RTT for WireWeaver alone, named as the host looks for them: 1 KiB up and
/// 256 bytes down. For a log beside them, run `rtt_target::rtt_init!` with all channels instead.
///
/// # Panics
///
/// The second time.
#[cfg(feature = "rtt-init")]
pub fn init_channels() -> (UpChannel, DownChannel) {
    let channels = rtt_target::rtt_init! {
        up: {
            0: {
                size: 1024,
                mode: rtt_target::ChannelMode::NoBlockTrim,
                name: "ww_up"
            }
        }
        down: {
            0: {
                size: 256,
                name: "ww_down"
            }
        }
    };
    (channels.up.0, channels.down.0)
}

/// Longest run of bytes a [BlockingRttSource] hands out at once.
const CHUNK_LEN: usize = 64 - RTT_OVERHEAD;

/// The host's bytes from an RTT down channel, cut into packets for [Server::on_packet](crate::blocking::Server::on_packet).
///
/// A stream has no packets, so a message can go on in the next one. The host's hello, wherever it is in the stream,
/// becomes a packet of its own.
pub struct BlockingRttSource {
    channel: DownChannel,
    cutter: Cutter,
}

impl BlockingRttSource {
    /// Shortest `packet` of [read_packet](Self::read_packet), and what the server takes as its packet length.
    pub const PACKET_LEN: usize = 64;

    /// A source that reads `channel`.
    pub const fn new(channel: DownChannel) -> Self {
        BlockingRttSource {
            channel,
            cutter: Cutter::new(),
        }
    }

    /// The next bytes, copied into `packet`, and their number. `None` when there are none; it never waits.
    pub fn read_packet(&mut self, packet: &mut [u8; Self::PACKET_LEN]) -> Option<usize> {
        self.cutter.next(|buf| self.channel.read(buf), packet)
    }
}

/// Finds the hello in the stream.
struct Cutter {
    scanner: Scanner,
    /// What came right after a hello, in `rest[..rest_len]`: not looked at yet.
    rest: [u8; CHUNK_LEN],
    rest_len: usize,
}

impl Cutter {
    const fn new() -> Self {
        Cutter {
            scanner: Scanner::new(Role::Host),
            rest: [0; CHUNK_LEN],
            rest_len: 0,
        }
    }

    /// The next packet, of what is left or else of what `read` gives.
    fn next(
        &mut self,
        read: impl FnOnce(&mut [u8]) -> usize,
        packet: &mut [u8; BlockingRttSource::PACKET_LEN],
    ) -> Option<usize> {
        let chunk = &mut packet[..CHUNK_LEN];
        let len = if self.rest_len > 0 {
            chunk.copy_from_slice(&self.rest);
            core::mem::take(&mut self.rest_len)
        } else {
            read(chunk)
        };
        if len == 0 {
            return None;
        }
        let Some((hello, end)) = self.scanner.scan(&chunk[..len]) else {
            return Some(len);
        };
        // what came before the hello is of an earlier session
        self.rest_len = len - end;
        self.rest[..self.rest_len].copy_from_slice(&chunk[end..len]);
        let frame = rtt::frame(&hello);
        packet[..frame.len()].copy_from_slice(&frame);
        Some(frame.len())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use core::cell::Cell;
    use std::vec::Vec;

    use rtt_target::ChannelMode;
    use ww_link::{Framing, Hello};

    use super::*;
    use crate::rtt::tests::{RING_LEN, up_channel};

    /// A host that doesn't read: the write fails when its time is over, or earlier when the server needs it to. The
    /// clock goes 1 ms with each look at it.
    #[test]
    fn a_write_that_nobody_reads_fails_in_time() {
        let ms = Cell::new(0);
        let clock = || {
            ms.set(ms.get() + 1);
            Instant::from_micros(ms.get() * 1000)
        };
        let mut sink = BlockingRttSink::new(up_channel(ChannelMode::NoBlockTrim), clock);
        assert!(sink.is_drained());
        assert_eq!(sink.write_message(0, &[7; 4]), Ok(true));
        assert!(!sink.is_drained());

        let too_long = [7; RING_LEN];
        assert_eq!(
            sink.write_message(0, &too_long),
            Err(RttError::WriteTimeout)
        );
        // it looks at the clock first when the ring is full
        assert_eq!(ms.get(), 1 + 50);

        sink.limit_wait(Some(Instant::from_micros(60_000)));
        assert_eq!(sink.write_message(0, &[7]), Err(RttError::WriteTimeout));
        assert_eq!(ms.get(), 60);
    }

    /// The packets of `stream` when each read gives at most `read_len` bytes.
    fn packets(mut stream: &[u8], read_len: usize) -> Vec<Vec<u8>> {
        let mut cutter = Cutter::new();
        let mut packets = Vec::new();
        let mut packet = [0; BlockingRttSource::PACKET_LEN];
        loop {
            let read = |buf: &mut [u8]| {
                let len = read_len.min(buf.len()).min(stream.len());
                buf[..len].copy_from_slice(&stream[..len]);
                stream = &stream[len..];
                len
            };
            match cutter.next(read, &mut packet) {
                Some(len) => packets.push(packet[..len].to_vec()),
                None => return packets,
            }
        }
    }

    /// Half a message of an earlier session, a hello, a message, and the hello of yet another host: each hello is a
    /// packet of its own at any read length, and what comes after the last one is handed out whole.
    #[test]
    fn a_hello_is_a_packet_of_its_own() {
        let first = Hello::new(Role::Host, 1, 0x55);
        let second = Hello::new(Role::Host, 1, 0x56);
        let mut stream = Vec::from([0x08, 20, 1, 2, 3]);
        stream.extend(rtt::frame(&first));
        stream.extend([0x03, 7, 8, 9]);
        stream.extend(rtt::frame(&second));
        stream.extend([0x01, 5]);
        for read_len in 1..=stream.len() {
            let packets = packets(&stream, read_len);
            let hellos: Vec<usize> = (0..packets.len())
                .filter(|&at| RttFraming::find_hello(&packets[at]).is_some())
                .collect();
            let [a, b] = hellos[..] else {
                panic!("two hellos, not {hellos:?} (reads of {read_len})");
            };
            assert_eq!(RttFraming::find_hello(&packets[a]), Some(first));
            assert_eq!(RttFraming::find_hello(&packets[b]), Some(second));
            // the first session's bytes come in order, without those that arrive in one read with the next hello, for
            // that ends the session; a short read hands out the start of the hello too, dropped with it by the server
            let session = [&[0x03, 7, 8, 9][..], &rtt::frame(&second)].concat();
            assert!(
                session.starts_with(&packets[a + 1..b].concat()),
                "reads of {read_len}"
            );
            assert_eq!(packets[b + 1..].concat(), [0x01, 5], "reads of {read_len}");
        }
    }
}
