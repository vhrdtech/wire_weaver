use std::sync::{Arc, Mutex};

use wire_weaver::shrink_wrap::{RefVec, UNib32};

use super::*;

/// What a fake tap was told, as text.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

struct FakeTap {
    log: Log,
    frames: bool,
}

impl Tap for FakeTap {
    fn wants_frames(&self) -> bool {
        self.frames
    }
    fn session(&mut self, session: &Session<'_>) {
        let info = session.device_info.as_slice().to_vec();
        let line = format!("session {} {info:?}", session.peer);
        self.log.0.lock().unwrap().push(line);
    }
    fn frame(&mut self, dir: Dir, bytes: &[u8]) {
        self.log
            .0
            .lock()
            .unwrap()
            .push(format!("frame {dir:?} {bytes:?}"));
    }
    fn message(&mut self, dir: Dir, kind: u8, bytes: &[u8]) {
        let line = format!("message {dir:?} {kind} {bytes:?}");
        self.log.0.lock().unwrap().push(line);
    }
    fn link_event(&mut self, event: &LinkEvent<'_>) {
        self.log.0.lock().unwrap().push(format!("event {event:?}"));
    }
}

fn source(log: &Log, frames: bool) -> TapSource {
    let log = log.clone();
    TapSource::new(move || {
        Box::new(FakeTap {
            log: log.clone(),
            frames,
        })
    })
}

fn session(peer: &str) -> Session<'_> {
    Session {
        side: ww_tap::Side::Host,
        medium: ww_tap::Medium::InProcess,
        framer: ww_tap::Framer::None,
        frame_size: UNib32(0),
        peer,
        device_info: RefVec::Slice { slice: &[] },
    }
}

#[test]
fn without_a_source_nothing_is_wanted() {
    let tap = ClientTap::new(None);
    assert!(!tap.wants_frames());
    assert!(!tap.wants_messages());
}

#[test]
fn the_sources_tap_gets_the_link_and_the_session_again_once_ready() {
    let log = Log::default();
    let mut tap = ClientTap::new(Some(&source(&log, true)));
    let mut rx_half = tap.clone();
    assert!(tap.wants_frames() && tap.wants_messages());
    tap.session(&session("dev"));
    tap.frame(Dir::Tx, &[1, 2]);
    rx_half.message(Dir::Rx, 0, &[3]);
    tap.link_ready(&[9, 9]);
    assert_eq!(
        log.take(),
        [
            "session dev []",
            "frame Tx [1, 2]",
            "message Rx 0 [3]",
            "session dev [9, 9]",
            "event LinkReady",
        ]
    );
    let without_frames = ClientTap::new(Some(&source(&log, false)));
    assert!(!without_frames.wants_frames());
}

#[test]
fn tracers_get_data_messages_and_link_changes_until_gone() {
    let mut tap = ClientTap::new(None);
    let (tx, mut rx) = mpsc::unbounded_channel();
    tap.add_tracer(tx);
    assert!(tap.wants_messages() && !tap.wants_frames());
    tap.link_ready(&[]);
    tap.message(Dir::Tx, ww_link::Kind::Data0 as u8, &[1]);
    // an empty event and a link message are no data
    tap.message(Dir::Rx, ww_link::Kind::Data2 as u8, &[]);
    tap.message(Dir::Rx, ww_link::Kind::Data2 as u8 + 1, &[5]);
    tap.message(Dir::Rx, ww_link::Kind::Data2 as u8, &[2]);
    tap.link_event(&LinkEvent::Error { what: "e" });
    tap.link_event(&LinkEvent::Disconnected {
        reason: "r",
        keep_streams: true,
    });
    let mut got = vec![];
    while let Ok(ev) = rx.try_recv() {
        got.push(format!("{ev:?}"));
    }
    assert_eq!(
        got,
        [
            "Connected",
            "Request { bytes: [1] }",
            "Event { bytes: [2] }",
            "Error { reason: \"e\" }",
            "Disconnected { reason: \"r\", keep_streams: true }",
        ]
    );
    drop(rx);
    tap.message(Dir::Tx, ww_link::Kind::Data0 as u8, &[1]);
    assert!(!tap.wants_messages(), "the gone tracer is dropped");
}

mod tokens {
    use super::*;
    use std::borrow::Cow;
    use wire_weaver::Priority;
    use wire_weaver::prelude::{DeserializeShrinkWrap, SerializeShrinkWrap};
    use wire_weaver::shrink_wrap::{RefBox, UVlq32Backfill};
    use wire_weaver::ww_version::{ApiHash, ApiHashPair};
    use ww_client_server::extended::ExtendedKind;
    use ww_client_server::hold::{HeldWrite, HoldEnd, HoldOp, HoldToken, Millis};
    use ww_client_server::mount::ApiTag;
    use ww_client_server::{PathKind, Request, RequestKind, resource_path, timed};

    const SECRET: u64 = 0x0123_4567_89ab_cdef;
    const REQUESTS: u8 = ww_link::Kind::Data0 as u8;

    fn request(kind: RequestKind<'_>) -> Vec<u8> {
        let mut buf = [0; 128];
        let path = resource_path([1, 20]);
        let request = Request {
            seq: UVlq32Backfill(0),
            priority: Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKind::absolute(&path),
            kind,
        };
        let len = request.to_ww_bytes(&mut buf).unwrap().len();
        Request::set_seq(&mut buf[..len], 300).unwrap().to_vec()
    }

    fn hold(op: &HoldOp<'_>) -> Vec<u8> {
        let kind = ExtendedKind::Hold { op: op.clone() };
        let op = RefBox::new(&kind);
        request(RequestKind::Extended { op })
    }

    fn has_secret(bytes: &[u8]) -> bool {
        bytes.windows(8).any(|at| at == SECRET.to_le_bytes())
    }

    /// What a recording has of `sent`: through a tap and through a tracer.
    fn recorded(sent: &[u8]) -> Vec<u8> {
        let log = Log::default();
        let mut tap = ClientTap::new(Some(&source(&log, false)));
        let (tx, mut rx) = mpsc::unbounded_channel();
        tap.add_tracer(tx);
        tap.message(Dir::Tx, REQUESTS, sent);
        let Ok(TraceEvent::Request { bytes }) = rx.try_recv() else {
            panic!("no request traced");
        };
        assert_eq!(log.take(), [format!("message Tx {REQUESTS} {bytes:?}")]);
        bytes
    }

    /// `sent` is recorded with zeros for the token, and nothing else differs.
    #[track_caller]
    fn blanked(sent: &[u8]) -> Vec<u8> {
        assert!(has_secret(sent), "{sent:02x?}");
        let recorded = recorded(sent);
        assert!(!has_secret(&recorded), "{recorded:02x?}");
        let at = sent.windows(8).position(|at| at == SECRET.to_le_bytes());
        let mut expected = sent.to_vec();
        expected[at.unwrap()..][..8].fill(0);
        assert_eq!(recorded, expected);
        recorded
    }

    #[test]
    fn a_recorded_hold_shows_no_token() {
        let token = HoldToken::from_random(SECRET);
        let path = resource_path([0]);
        let writes = [HeldWrite {
            path: RefVec::Slice { slice: &path },
            value: RefVec::Slice { slice: &[1, 2] },
        }];
        let ops = [
            HoldOp::Take {
                token,
                time: Some(Millis::new(UNib32(500))),
                who: "bench",
            },
            HoldOp::Feed { token },
            HoldOp::Values {
                token,
                writes: RefVec::Slice { slice: &writes },
            },
            HoldOp::End {
                token,
                how: HoldEnd::Closed,
            },
        ];
        for op in &ops {
            let recorded = blanked(&hold(op));
            let read = Request::from_ww_bytes(&recorded).unwrap();
            assert_eq!(read.seq.0, 300);
            // the debug form leaves the token out, all else is the same
            let read = read.kind.hold().unwrap().make_owned().unwrap();
            assert_eq!(
                format!("{read:?}"),
                format!("{:?}", op.make_owned().unwrap())
            );
        }
    }

    #[test]
    fn a_hold_inside_at_shows_no_token() {
        let op = HoldOp::Feed {
            token: HoldToken::from_random(SECRET),
        };
        let op = ExtendedKind::Hold { op };
        let kind = RequestKind::Extended {
            op: RefBox::new(&op),
        };
        let recorded = blanked(&request(RequestKind::At {
            t: timed::AT_ONCE,
            kind: RefBox::new(&kind),
        }));
        let RequestKind::At { kind, .. } = Request::from_ww_bytes(&recorded).unwrap().kind else {
            panic!("not timed");
        };
        assert!(kind.read().unwrap().hold().is_some());
    }

    #[test]
    fn a_hold_in_a_mounted_api_shows_no_token() {
        let tag = [9, 8, 7, 6];
        let tag = ApiTag::of(&ApiHashPair {
            no_docs: ApiHash {
                hash: RefVec::Slice { slice: &tag },
            },
            with_docs: ApiHash::new(&[]),
        })
        .unwrap();
        let in_mount = |kind: &RequestKind<'_>| {
            let op = ExtendedKind::InMount {
                api: tag,
                kind: RefBox::new(kind),
            };
            request(RequestKind::Extended {
                op: RefBox::new(&op),
            })
        };
        let op = HoldOp::Feed {
            token: HoldToken::from_random(SECRET),
        };
        let hold = ExtendedKind::Hold { op };
        let hold = RequestKind::Extended {
            op: RefBox::new(&hold),
        };
        let recorded = blanked(&in_mount(&hold));
        let kind = Request::from_ww_bytes(&recorded).unwrap().kind;
        assert!(kind.innermost().unwrap().hold().is_some());

        // any other request into a slot is recorded as it is
        let read = in_mount(&RequestKind::Read);
        let kept = without_token(REQUESTS, &read);
        assert!(matches!(kept, Cow::Borrowed(b) if b == read), "{kept:?}");
    }

    #[test]
    fn an_operation_of_a_newer_client_is_left_out() {
        let op = HoldOp::Feed {
            token: HoldToken::from_random(SECRET),
        };
        let mut sent = hold(&op);
        let token = sent.windows(8).position(|at| at == SECRET.to_le_bytes());
        // the operation's number is in front of the token, in a byte of its own or after the request kind's: one no
        // client has yet
        let number = &mut sent[token.unwrap() - 1];
        *number = match *number {
            0x10 => 0x60,
            n => (n & 0xf0) | 0x06,
        };
        let recorded = recorded(&sent);
        assert!(!has_secret(&recorded), "{recorded:02x?}");
        assert!(Request::from_ww_bytes(&recorded).is_ok());
    }

    #[test]
    fn a_kind_of_a_newer_client_is_left_out() {
        let mut sent = hold(&HoldOp::Feed {
            token: HoldToken::from_random(SECRET),
        });
        let token = sent.windows(8).position(|at| at == SECRET.to_le_bytes());
        // the kind's number and the operation's share the byte in front of the token
        let numbers = &mut sent[token.unwrap() - 1];
        assert_eq!(*numbers, 0x01);
        *numbers = 0x51;
        let kind = Request::from_ww_bytes(&sent).unwrap().kind;
        assert!(kind.hold().is_none(), "{kind:?}");
        assert!(!has_secret(&recorded(&sent)));
    }

    #[test]
    fn no_other_message_is_copied() {
        let describe = hold(&HoldOp::Describe);
        let read = request(RequestKind::Read);
        for bytes in [&describe[..], &read, &[], &[0xff; 3]] {
            let kept = without_token(REQUESTS, bytes);
            assert!(matches!(kept, Cow::Borrowed(b) if b == bytes), "{kept:?}");
        }
        let feed = hold(&HoldOp::Feed {
            token: HoldToken::from_random(SECRET),
        });
        // the same bytes as an event are something else
        let event = without_token(ww_link::Kind::Data2 as u8, &feed);
        assert!(matches!(event, Cow::Borrowed(_)));
    }
}
