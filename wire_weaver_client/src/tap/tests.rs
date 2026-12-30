use std::sync::{Arc, Mutex};

use wire_weaver::shrink_wrap::{RefVec, UNib32};

use super::*;
use crate::client::arming::paths::MOUNTS_MAX;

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
    use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
    use wire_weaver::shrink_wrap::{RefBox, UVlq32Backfill};
    use wire_weaver::ww_version::{ApiHash, ApiHashPair};
    use ww_client_server::extended::ExtendedKind;
    use ww_client_server::hold::{HeldWrite, HoldEnd, HoldOp, HoldToken, Millis};
    use ww_client_server::mount::ApiTag;
    use ww_client_server::{
        MultiArgs, MultiIndex, PathKind, Request, RequestKind, ResourceIndex, resource_path, timed,
    };

    const SECRET: u64 = 0x0123_4567_89ab_cdef;
    const REQUESTS: u8 = ww_link::Kind::Data0 as u8;

    fn request(kind: RequestKind<'_>) -> Vec<u8> {
        request_to(&resource_path([1, 20]), kind)
    }

    fn request_to(path: &[ResourceIndex], kind: RequestKind<'_>) -> Vec<u8> {
        bytes_of(Request {
            seq: UVlq32Backfill(0),
            priority: Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKind::absolute(path),
            kind,
        })
    }

    fn bytes_of(request: Request<'_>) -> Vec<u8> {
        let mut buf = [0; 128];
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

    /// The request `kind` at `path`, into a mount slot whose API it names.
    fn in_mount(path: &[ResourceIndex], kind: &RequestKind<'_>) -> Vec<u8> {
        let api = ApiTag::of(&ApiHashPair {
            no_docs: ApiHash::new(&[9, 8, 7, 6]),
            with_docs: ApiHash::new(&[]),
        })
        .unwrap();
        let op = ExtendedKind::InMount {
            api,
            kind: RefBox::new(kind),
        };
        let op = RefBox::new(&op);
        request_to(path, RequestKind::Extended { op })
    }

    #[test]
    fn a_hold_in_a_mounted_api_shows_no_token() {
        let path = resource_path([1, 20]);
        let op = HoldOp::Feed {
            token: HoldToken::from_random(SECRET),
        };
        let hold = ExtendedKind::Hold { op };
        let hold = RequestKind::Extended {
            op: RefBox::new(&hold),
        };
        let recorded = blanked(&in_mount(&path, &hold));
        let kind = Request::from_ww_bytes(&recorded).unwrap().kind;
        assert!(kind.innermost().unwrap().hold().is_some());

        // any other request into a slot is recorded as it is
        let read = in_mount(&path, &RequestKind::Read);
        let kept = without_secret(REQUESTS, &read, &ArmingPaths::default());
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

    /// A call of item `id` of the trait `Arming` mounted at /1/20, which has the secret in front.
    fn arming(id: u32) -> Vec<u8> {
        let mut args = SECRET.to_le_bytes().to_vec();
        args.extend([7, 8, 9]);
        request_to(
            &resource_path([1, 20, id]),
            RequestKind::Call {
                args: TailBytes(&args),
            },
        )
    }

    /// What a recording that started before the program armed the level has of `sent`.
    fn recorded_armed(sent: &[u8]) -> Vec<u8> {
        let log = Log::default();
        let mut tap = ClientTap::new(Some(&source(&log, false)));
        let armings = ArmingPaths::default();
        tap.know_armings(&armings);
        let (tx, mut rx) = mpsc::unbounded_channel();
        tap.add_tracer(tx);
        armings.note(resource_path([1, 20]).to_vec());
        let shown = shown(Some(&tap), REQUESTS, sent).to_vec();
        tap.message(Dir::Tx, REQUESTS, sent);
        let Ok(TraceEvent::Request { bytes }) = rx.try_recv() else {
            panic!("no request traced");
        };
        assert_eq!(log.take(), [format!("message Tx {REQUESTS} {bytes:?}")]);
        assert_eq!(shown, bytes, "a log has what a recording has");
        bytes
    }

    /// `sent` with zeros in place of the `len` bytes that start with the secret.
    fn zeros(sent: &[u8], len: usize) -> Vec<u8> {
        let at = sent.windows(8).position(|at| at == SECRET.to_le_bytes());
        let mut expected = sent.to_vec();
        expected[at.expect("it has the secret")..][..len].fill(0);
        expected
    }

    #[test]
    fn past_the_limit_of_mounts_a_recording_has_no_arguments() {
        let armings = ArmingPaths::default();
        let sent = arming(1);
        let kept = |armings: &ArmingPaths| without_secret(REQUESTS, &sent, armings).to_vec();
        for id in 0..MOUNTS_MAX as u32 {
            armings.note(resource_path([2, id]).to_vec());
        }
        assert_eq!(kept(&armings), sent, "every mount is known, and it is none");
        armings.note(resource_path([1, 20]).to_vec());
        assert_eq!(kept(&armings), zeros(&sent, 11));
    }

    #[test]
    fn a_recorded_arming_shows_no_id() {
        for id in 0..=2 {
            let sent = arming(id);
            assert_eq!(recorded_armed(&sent), zeros(&sent, 8), "item {id}");
        }
        // a call of a newer version of the trait: the id may be anywhere in it
        let sent = arming(5);
        assert_eq!(recorded_armed(&sent), zeros(&sent, 11));
    }

    #[test]
    fn an_arming_in_a_mounted_api_shows_no_id() {
        let args = SECRET.to_le_bytes();
        let call = RequestKind::Call {
            args: TailBytes(&args),
        };
        let sent = in_mount(&resource_path([1, 20, 1]), &call);
        assert_eq!(recorded_armed(&sent), zeros(&sent, 8));
        let elsewhere = in_mount(&resource_path([1, 21, 1]), &call);
        assert_eq!(recorded_armed(&elsewhere), elsewhere);
    }

    #[test]
    fn a_later_arming_shows_no_id() {
        let args = SECRET.to_le_bytes();
        let call = RequestKind::Call {
            args: TailBytes(&args),
        };
        let sent = request_to(
            &resource_path([1, 20, 1]),
            RequestKind::At {
                t: timed::AT_ONCE,
                kind: RefBox::new(&call),
            },
        );
        assert_eq!(recorded_armed(&sent), zeros(&sent, 8));
    }

    #[test]
    fn an_arming_among_others_shows_no_id() {
        let args = SECRET.to_le_bytes();
        let ping = resource_path([1])[0];
        let each = |path: &[u32], index: u32, in_each| {
            let path: Vec<_> = path.iter().flat_map(|id| resource_path([*id])).collect();
            request_to(
                &path,
                RequestKind::MultiCall {
                    multi_idx: MultiIndex::Range(UNib32(index)..UNib32(index + 1)),
                    in_each_array_id: in_each,
                    multi_args: MultiArgs::Same(RefVec::Slice { slice: &args }),
                },
            )
        };
        // two calls of one trait, and one call of two traits
        for sent in [each(&[1, 20], 1, None), each(&[1], 20, Some(ping))] {
            assert_eq!(recorded_armed(&sent), zeros(&sent, 8));
        }
        let elsewhere = each(&[1], 19, Some(ping));
        assert_eq!(recorded_armed(&elsewhere), elsewhere);
    }

    #[test]
    fn a_call_of_another_item_is_recorded_as_it_was() {
        let args = SECRET.to_le_bytes();
        let elsewhere = [
            resource_path([1, 21, 0]).to_vec(),
            resource_path([1, 20]).to_vec(),
        ];
        for path in elsewhere {
            let sent = request_to(
                &path,
                RequestKind::Call {
                    args: TailBytes(&args),
                },
            );
            assert_eq!(recorded_armed(&sent), sent);
        }
    }

    #[test]
    fn an_arming_by_the_traits_name_shows_no_id() {
        let args = SECRET.to_le_bytes();
        let path = resource_path([0]);
        let sent = bytes_of(Request {
            seq: UVlq32Backfill(0),
            priority: Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKind::GlobalFull {
                gid: ww_version::FullVersion::new("ww_arming", ww_version::Version::new(0, 1, 0)),
                trait_name: "Arming",
                path_from_trait: RefVec::Slice { slice: &path },
            },
            kind: RequestKind::Call {
                args: TailBytes(&args),
            },
        });
        assert_eq!(recorded(&sent), zeros(&sent, 8), "no mount is known");
    }

    /// `Arming` is mounted at /1/20: the trait at /1 has it at 20.
    #[test]
    fn an_arming_within_a_trait_called_by_its_name_shows_no_id() {
        let args = SECRET.to_le_bytes();
        let sent = |path: &[ResourceIndex]| {
            bytes_of(Request {
                seq: UVlq32Backfill(0),
                priority: Priority::NORMAL.to_wire(),
                context: None,
                path_kind: PathKind::GlobalFull {
                    gid: ww_version::FullVersion::new(
                        "motor_api",
                        ww_version::Version::new(1, 0, 0),
                    ),
                    trait_name: "Motor",
                    path_from_trait: RefVec::Slice { slice: path },
                },
                kind: RequestKind::Call {
                    args: TailBytes(&args),
                },
            })
        };
        let ping = sent(&resource_path([20, 1]));
        assert_eq!(recorded_armed(&ping), zeros(&ping, 8));
        let other = sent(&resource_path([21, 1]));
        assert_eq!(recorded_armed(&other), other);
    }

    #[test]
    fn no_other_message_is_copied() {
        let describe = hold(&HoldOp::Describe);
        let read = request(RequestKind::Read);
        for bytes in [&describe[..], &read, &[], &[0xff; 3]] {
            let kept = without_secret(REQUESTS, bytes, &ArmingPaths::default());
            assert!(matches!(kept, Cow::Borrowed(b) if b == bytes), "{kept:?}");
        }
        let feed = hold(&HoldOp::Feed {
            token: HoldToken::from_random(SECRET),
        });
        // the same bytes as an event are something else
        let event = without_secret(ww_link::Kind::Data2 as u8, &feed, &ArmingPaths::default());
        assert!(matches!(event, Cow::Borrowed(_)));
    }
}
