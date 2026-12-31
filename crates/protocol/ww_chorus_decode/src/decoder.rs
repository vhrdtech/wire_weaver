//! Events out of the frames of a capture.

use std::sync::Arc;
use std::time::Duration;

use ww_link::can::{CLASSIC_FRAME_LEN, CanId};
use ww_link::{Kind, Priority};

use crate::assembly::Outcome;
use crate::capture::{Frame, Record};
use crate::event::{Address, Broken, BusError, Event, EventKind, Foreign, LinkMessage};
use crate::interfaces::{Cut, Interfaces};
use crate::message::{Envelope, Reader};
use crate::names::Names;

/// Decodes a capture, one [Record] after another. It takes anything: what isn't Chorus, or is broken, becomes an
/// [Event] that says so, and the next frame goes on.
pub struct Decoder {
    reader: Reader,
    interfaces: Interfaces,
    /// The time of the last record.
    now: Duration,
}

impl Decoder {
    /// A decoder that names things by `names`.
    pub fn new(names: Names) -> Self {
        Self {
            reader: Reader::new(names),
            interfaces: Interfaces::default(),
            now: Duration::ZERO,
        }
    }

    /// Lets the messages whose end has not come hold at most `bytes` of memory together, instead of
    /// [OPEN_MAX](crate::OPEN_MAX). Above it the oldest ones are given up, each with an event
    /// ([Broken::TooMuchOpen]).
    pub fn with_open_max(mut self, bytes: usize) -> Self {
        self.interfaces.open_max = bytes;
        self
    }

    /// The events of the next frame: none while a message is not complete, or several.
    pub fn push(&mut self, record: &Record) -> Vec<Event> {
        self.now = record.time;
        let kinds = match &record.frame {
            Frame::Data {
                id, extended, data, ..
            } => {
                let kinds = bus_link_id(*id, *extended, data)
                    .and_then(|can_id| self.data(&record.interface, can_id, data));
                kinds.unwrap_or_else(|why| {
                    vec![EventKind::Foreign {
                        id: *id,
                        extended: *extended,
                        data: data.clone(),
                        why,
                    }]
                })
            }
            Frame::Remote { id, extended } => vec![EventKind::Foreign {
                id: *id,
                extended: *extended,
                data: Vec::new(),
                why: Foreign::Remote,
            }],
            Frame::Error { class, data } => vec![EventKind::Bus(BusError {
                class: *class,
                data: data.clone(),
            })],
        };
        let event = |kind| Event {
            time: record.time,
            interface: Arc::clone(&record.interface),
            kind,
        };
        let mut events: Vec<Event> = kinds.into_iter().map(event).collect();
        let cuts = self.interfaces.enforce_limit();
        events.extend(self.cut(cuts, Broken::TooMuchOpen));
        events
    }

    /// The messages that the end of the capture cut.
    pub fn finish(&mut self) -> Vec<Event> {
        let cuts = self.interfaces.finish();
        self.cut(cuts, Broken::CaptureEnded)
    }

    fn cut(&self, cuts: Vec<Cut>, why: Broken) -> Vec<Event> {
        let event = |cut: Cut| {
            let (from, level) = cut.sender;
            Event {
                time: self.now,
                interface: cut.interface,
                kind: EventKind::Broken {
                    from: Address::source(from),
                    to: self.reader.destination(cut.to),
                    priority: Priority::saturating(level),
                    why,
                },
            }
        };
        cuts.into_iter().map(event).collect()
    }

    fn data(
        &mut self,
        interface: &Arc<str>,
        id: CanId,
        data: &[u8],
    ) -> Result<Vec<EventKind>, Foreign> {
        let outcomes = self.interfaces.push(interface, id, data)?;
        let kinds = outcomes
            .into_iter()
            .map(|outcome| self.event(interface, id, outcome));
        Ok(kinds.collect())
    }

    fn event(&mut self, interface: &Arc<str>, id: CanId, outcome: Outcome) -> EventKind {
        let priority = id.priority;
        let from = Address::source(id.source);
        match outcome {
            Outcome::Lost => EventKind::Lost { from, priority },
            Outcome::Repeated => EventKind::Repeated { from, priority },
            Outcome::Broken { to, why } => EventKind::Broken {
                from,
                to: self.reader.destination(to),
                priority,
                why,
            },
            Outcome::Message { kind, bytes } if kind == Kind::Data1 as u8 => {
                let envelope = Envelope {
                    interface,
                    from: id.source,
                    to: id.destination,
                    priority,
                };
                EventKind::Chorus(self.reader.read(&envelope, &bytes))
            }
            Outcome::Message { kind, bytes } => EventKind::Link(LinkMessage {
                from,
                to: self.reader.destination(id.destination),
                priority,
                kind,
                data: bytes,
            }),
        }
    }
}

/// The identifier of a frame of the bus link, or why it isn't one.
fn bus_link_id(id: u32, extended: bool, data: &[u8]) -> Result<CanId, Foreign> {
    if !extended {
        return Err(Foreign::StandardId);
    }
    let id = CanId::from_raw(id).ok_or(Foreign::OtherProtocol)?;
    if !id.packed && data.len() > CLASSIC_FRAME_LEN {
        return Err(Foreign::WrongForm);
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use shrink_wrap::prelude::*;
    use shrink_wrap::tail_bytes::TailBytes;
    use shrink_wrap::un::{U2, U23};
    use ww_chorus::bulk::{BulkMessage, ChunkCount, ChunkIndex, Progress, RoundSeq, TransferSeq};
    use ww_chorus::discovery::BUS_NODE_GID;
    use ww_chorus::{ChorusError, ChorusMessage, ChorusTarget};
    use ww_chorus_api::{HostHeartbeat, HostId, TimeQuality, TimeSync, TimeSyncSeq, Uptime};
    use ww_client_server::ResourceIndex;
    use ww_si::origins::UnixMicros;

    use super::*;
    use crate::interfaces::INTERFACES_MAX;
    use crate::testing::{Frames, HOST};

    const NODE: u8 = 5;
    const CHORUS: u8 = Kind::Data1 as u8;

    /// A bus of a host and a node, without a bus API.
    struct Bench {
        host: Frames,
        node: Frames,
        decoder: Decoder,
    }

    impl Bench {
        fn new() -> Self {
            Self {
                host: Frames::new(HOST, false),
                node: Frames::new(NODE, false),
                decoder: Decoder::new(Names::default()),
            }
        }

        /// The texts of what `message`, sent to the node or as its reply, shows.
        fn send(&mut self, message: &ChorusMessage<'_>) -> Vec<String> {
            let mut buf = [0; 256];
            let bytes = message.to_ww_bytes(&mut buf).expect("a short message");
            let reply = matches!(
                message,
                ChorusMessage::Value { .. } | ChorusMessage::Refused { .. }
            );
            self.send_bytes(reply, CHORUS, bytes)
        }

        fn send_bytes(&mut self, reply: bool, kind: u8, bytes: &[u8]) -> Vec<String> {
            let frames = if reply {
                self.node.message(HOST, kind, bytes)
            } else {
                self.host.message(NODE, kind, bytes)
            };
            let mut events = Vec::new();
            for sent in frames {
                let record = data("can0", sent.id.to_raw(), true, sent.data);
                events.extend(self.decoder.push(&record));
            }
            events.iter().map(|event| event.kind.to_string()).collect()
        }
    }

    fn data(interface: &str, id: u32, extended: bool, data: Vec<u8>) -> Record {
        Record {
            time: Duration::ZERO,
            interface: Arc::from(interface),
            frame: Frame::Data {
                id,
                extended,
                fd: data.len() > CLASSIC_FRAME_LEN,
                data,
            },
        }
    }

    fn call(seq: u32) -> ChorusMessage<'static> {
        ChorusMessage::Call {
            seq: UNib32(seq),
            target: ChorusTarget::Item {
                trait_gid: BUS_NODE_GID,
                item: ResourceIndex::new(UNib32(7)),
            },
            args: TailBytes(&[]),
        }
    }

    fn value(seq: u32, data: &[u8]) -> ChorusMessage<'_> {
        ChorusMessage::Value {
            seq: UNib32(seq),
            data: TailBytes(data),
        }
    }

    fn at<'i>(seq: u32, inner: &'i ChorusMessage<'i>) -> ChorusMessage<'i> {
        ChorusMessage::At {
            seq: UNib32(seq),
            t: UnixMicros::from_raw(3_000_004),
            inner: RefBox::new(inner),
        }
    }

    #[test]
    fn replies_are_named_by_their_requests() {
        let mut bench = Bench::new();
        let sent = bench.send(&call(3));
        assert_eq!(sent, ["node 48 -> node 5: call BusNode.#7(), seq 3"]);
        let done = bench.send(&value(3, &[]));
        assert_eq!(done, ["node 5 -> node 48: reply BusNode.#7: done, seq 3"]);
        let unknown = bench.send(&value(4, &[1, 2]));
        let text = "node 5 -> node 48: reply an unknown item: 0x0102, seq 4";
        assert_eq!(unknown, [text]);
        let refused = bench.send(&ChorusMessage::Refused {
            seq: UNib32(3),
            error: ChorusError::AtQueueFull,
        });
        let text = "node 5 -> node 48: refuse BusNode.#7: queue of timed requests full, seq 3";
        assert_eq!(refused, [text]);
    }

    #[test]
    fn a_timed_request_is_answered_twice() {
        let mut bench = Bench::new();
        let sent = bench.send(&at(1, &call(2)));
        let text = "node 48 -> node 5: at 3.000004 call BusNode.#7(), seq 2, queued as seq 1";
        assert_eq!(sent, [text]);
        let queued = bench.send(&value(1, &[]));
        let text = "node 5 -> node 48: reply BusNode.#7: queued, seq 1";
        assert_eq!(queued, [text]);
        let done = bench.send(&value(2, &[]));
        assert_eq!(done, ["node 5 -> node 48: reply BusNode.#7: done, seq 2"]);
    }

    #[test]
    fn a_timed_request_with_one_id_shows_two_results() {
        let mut bench = Bench::new();
        bench.send(&at(1, &call(1)));
        let text = "node 5 -> node 48: reply BusNode.#7: done, seq 1";
        for _ in 0..2 {
            assert_eq!(bench.send(&value(1, &[])), [text]);
        }
    }

    #[test]
    fn a_timed_request_in_another_is_not_followed() {
        let sent = Bench::new().send(&at(1, &at(2, &call(3))));
        assert_eq!(sent.len(), 1);
        let text = "unreadable: a timed message that holds no request";
        assert!(sent[0].contains(text), "{sent:?}");
    }

    #[test]
    fn a_host_shows_its_roles() {
        let host = |allocator, starting| {
            Bench::new().send(&ChorusMessage::Host(HostHeartbeat {
                allocator,
                time_leader: false,
                starting,
                reserved: U2::new(0).expect("2 bits"),
                uptime: Uptime::new(U23::new(7).expect("23 bits")),
                host: HostId(0x1f),
            }))
        };
        let start = "node 48 -> node 5: host:";
        let tail = "up 7 s, host 0x0000001f";
        let runs = format!("{start} running, hands out node ids, {tail}");
        assert_eq!(host(true, false), [runs]);
        assert_eq!(
            host(false, true),
            [format!("{start} starting, no roles, {tail}")]
        );
    }

    #[test]
    fn a_time_sync_shows_its_time() {
        let sync = |prev| {
            Bench::new().send(&ChorusMessage::TimeSync(TimeSync {
                seq: TimeSyncSeq::new(U4::new(3).expect("4 bits")),
                quality: TimeQuality::HOST,
                prev: UnixMicros::from_raw(U52::new(prev).expect("52 bits")),
            }))
        };
        let start = "node 48 -> node 5: time sync: number 3, quality 6";
        let text = format!("{start}, the one before it was at 3.000004");
        assert_eq!(sync(3_000_004), [text]);
        assert_eq!(sync(0), [format!("{start}, no time yet")]);
    }

    #[test]
    fn a_bulk_transfer_shows_how_far_a_node_is() {
        let report = BulkMessage::Report {
            transfer: TransferSeq::new(2),
            round: RoundSeq::new(9),
            progress: Progress::Receiving {
                dropped: ChunkCount::new(UNib32(1)),
                next: ChunkIndex::new(UNib32(40)),
                window: ChunkCount::new(UNib32(128)),
                have: TailBytes(&[0b110]),
            },
        };
        let text = "node 48 -> node 5: bulk transfer 2, question 9: misses chunk 40, has 2 after it, \
                    had no room for 1";
        assert_eq!(Bench::new().send(&ChorusMessage::Bulk(report)), [text]);
    }

    #[test]
    fn any_bytes_give_one_event() {
        let mut bench = Bench::new();
        for first in 0..=u8::MAX {
            for len in 0..12 {
                let mut bytes = vec![first; len];
                if let Some(last) = bytes.last_mut() {
                    *last = 0xFF;
                }
                let shown = bench.send_bytes(false, CHORUS, &bytes);
                assert_eq!(shown.len(), 1, "{bytes:x?}: {shown:?}");
            }
        }
    }

    #[test]
    fn other_kinds_of_the_link() {
        let mut bench = Bench::new();
        let sent = bench.send_bytes(false, Kind::Data0 as u8, &[1, 2, 3]);
        let text = "node 48 -> node 5: client-server message, 3 bytes";
        assert_eq!(sent, [text]);
    }

    #[test]
    fn unfinished_messages_have_a_limit_together() {
        const OPEN: usize = 100_000;
        const SENDERS: u8 = 40;
        let interface = |source: u8| format!("can{}", source % 2);
        let mut decoder = Decoder::new(Names::default()).with_open_max(OPEN);
        let mut events = Vec::new();
        for source in 1..=SENDERS {
            let mut frames = Frames::new(source, true).message(NODE, 0, &[1; 5000]);
            frames.pop();
            for sent in frames {
                let record = data(&interface(source), sent.id.to_raw(), true, sent.data);
                events.extend(decoder.push(&record));
                assert!(decoder.interfaces.held() <= OPEN);
            }
        }
        // 40 times almost 5000 bytes are twice the limit
        assert!(events.len() >= 15, "{events:?}");
        for (event, source) in events.iter().zip(1..) {
            assert_eq!(*event.interface, interface(source));
            let why = "broken message, given up, too much was unfinished at once";
            let text = format!("node {source} -> node 5: {why}");
            assert_eq!(event.kind.to_string(), text);
        }
        let left = decoder.finish().len();
        assert_eq!(events.len() + left, usize::from(SENDERS));
    }

    #[test]
    fn interfaces_are_followed_apart() {
        let mut decoder = Decoder::new(Names::default());
        let mut interfaces = Vec::new();
        for i in 0..=INTERFACES_MAX {
            let mut frames = Frames::new(HOST, false).message(NODE, 0, &[1; 20]);
            let first = frames.remove(0);
            let record = data(&format!("can{i}"), first.id.to_raw(), true, first.data);
            interfaces.push(decoder.push(&record));
        }
        let last = interfaces.pop().expect("one too many");
        assert!(interfaces.iter().all(Vec::is_empty), "{interfaces:?}");
        let why = |event: &Event| match event.kind {
            EventKind::Foreign { why, .. } => Some(why),
            _ => None,
        };
        let why: Vec<_> = last.iter().map(why).collect();
        assert_eq!(why, [Some(Foreign::TooManyInterfaces)]);
        assert_eq!(decoder.finish().len(), INTERFACES_MAX);
    }
}
