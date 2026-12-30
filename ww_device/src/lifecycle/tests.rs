extern crate std;
use std::vec::Vec;

use wire_weaver::WireWeaverApiBackend;
use wire_weaver::lifecycle::{LevelKey, SafeValue};
use ww_client_server::hold::{self as contract, write_hold};
use ww_client_server::ww_si::Fixed;
use ww_client_server::{Event as Answered, EventKind, resource_path};
use ww_link::{FullVersion, Message};
use ww_version::Version;

use super::*;
use crate::blocking;
use crate::tests::{Packets, config, get_device_info, link_setup};
use crate::waiting::{RequestQueue, Waiting};
use ww_client_server::RequestKind;

const LEVELS: &[Level] = &[Level {
    key: LevelKey::new(1),
    path: &[Some(0)],
    first: Place::new(0).expect("the first place"),
    elements: Fixed::new(1),
    hold: Some(HoldRule {
        required: false,
        keep_going: false,
        time: Millis::new(500),
        time_max: Millis::new(500),
    }),
    limit: None,
}];

/// The values its only property was set to.
#[derive(Default)]
struct Output(Vec<u8>);

impl Levels for Output {
    fn levels(&self) -> &'static [Level] {
        LEVELS
    }

    fn forget(&mut self, _place: Place) {}

    fn step(&mut self, _place: Place, _event: Event, _now: Instant) -> Step {
        Step::Done
    }

    fn safe_value<'b>(
        &mut self,
        _place: Place,
        _event: Event,
        index: usize,
        path: &'b mut [UNib32],
        value: &'b mut [u8],
    ) -> Result<Option<SafeValue<'b>>, ShrinkWrapError> {
        if index > 0 {
            return Ok(None);
        }
        path[..2].fill(UNib32(0));
        value[0] = 0;
        Ok(Some(SafeValue {
            path: &path[..2],
            value: &value[..1],
        }))
    }

    fn check(&self, _path: &[UNib32], _value: &[u8]) -> Result<(), CheckError> {
        Err(CheckError::NotWritable)
    }
}

impl WireWeaverApiBackend for Output {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        _origin: &wire_weaver::CallContext,
        _out: &mut wire_weaver::BlockingEventQueue<'_>,
        _medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let request = Request::from_ww_bytes(data)?;
        let RequestKind::Write { data } = &request.kind else {
            panic!("only writes in these tests");
        };
        self.0.push(data.0[0]);
        Answered {
            seq: UVlq32(request.seq.0),
            result: Ok(EventKind::Written),
        }
        .to_ww_bytes(scratch)
    }

    fn version(&self) -> FullVersion<'_> {
        FullVersion::new("test_api", Version::new(0, 3, 1))
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

type Device<'a> =
    blocking::Server<'a, &'a mut Packets, (), WithHolds<Waiting<'a, crate::timed::NoTimed, 4, 32>>>;

/// Runs `test` on a device whose only level is held since 100 ms.
fn with_held_output(test: impl FnOnce(&mut Device<'_>, &mut Output)) {
    let holds = std::boxed::Box::leak(std::boxed::Box::new(Holds::<1>::new()));
    let mut queue = RequestQueue::<4, 32>::new();
    let mut sent = Packets::default();
    let (mut frame, mut rx) = ([0; 64], [0; 320]);
    let (mut scratch, mut events) = ([0; 256], [0; 256]);
    let mut server = blocking::Server::new(
        config(),
        &mut sent,
        &mut frame,
        &mut rx,
        &mut scratch,
        &mut events,
    )
    .with_waiting(&mut queue)
    .with_lifecycle(holds);
    let mut output = Output::default();
    server.on_transport_up(Instant::from_millis(100));
    let host = FullVersion::new("test_api", Version::new(0, 3, 0));
    for message in [get_device_info(), link_setup(host)] {
        feed(&mut server, &mut output, 100, &message);
    }
    assert!(server.is_up());
    ask(
        &mut server,
        &mut output,
        100,
        &HoldOp::Take {
            token: HoldToken::from_random(5),
            time: None,
            who: "bench",
        },
    );
    assert!(holds.gate().any_held());
    test(&mut server, &mut output);
}

fn feed(server: &mut Device<'_>, output: &mut Output, ms: u64, message: &Message<'_>) {
    let mut buf = [0; 256];
    let (kind, payload) = message.encode(&mut buf).unwrap();
    server.on_message(Instant::from_millis(ms), kind, payload, output);
}

fn ask(server: &mut Device<'_>, output: &mut Output, ms: u64, op: &HoldOp<'_>) {
    let mut buf = [0; 64];
    let bytes = write_hold(&mut buf, 1, Priority::NORMAL, &resource_path([0]), op).unwrap();
    feed(server, output, ms, &Message::Data { channel: 0, bytes });
}

fn set(server: &mut Device<'_>, output: &mut Output, ms: u64, value: u8) {
    let mut buf = [0; 32];
    let path = resource_path([0, 0]);
    let kind = PlainKind::Write(&[value]);
    let bytes = write_request(&mut buf, 2, Priority::NORMAL, &path, kind).unwrap();
    feed(server, output, ms, &Message::Data { channel: 0, bytes });
}

#[test]
fn a_request_that_waits_for_its_turn_is_dropped() {
    with_held_output(|server, output| {
        set(server, output, 200, 7);
        set(server, output, 200, 8);
        assert!(output.0.is_empty(), "both wait");
        server.poll_timed(Instant::from_millis(600), output);
        assert_eq!(output.0, [0]);
        assert_eq!(server.timed_timeout(), None, "nothing waits any more");
        // a new one is a new command
        set(server, output, 700, 9);
        server.poll_timed(Instant::from_millis(700), output);
        assert_eq!(output.0, [0, 9]);
    });
}

/// The holder's word comes after what it asked for before.
#[test]
fn a_holder_that_ends_its_hold_gets_its_requests_done_first() {
    for (how, values) in [(HoldEnd::Closed, &[7, 0][..]), (HoldEnd::Lost, &[0][..])] {
        with_held_output(|server, output| {
            set(server, output, 200, 7);
            let token = HoldToken::from_random(5);
            ask(server, output, 200, &HoldOp::End { token, how });
            server.poll_timed(Instant::from_millis(200), output);
            assert_eq!(output.0, values, "{how:?}");
        });
    }
}

/// The answers written with errors as bytes are those of the contract's types, after the list was kept and read again.
#[test]
fn a_record_has_the_bytes_of_the_contract() {
    let common = CommonError::Refused {
        reason: Detail::text("too hot"),
    };
    let errors = [
        Error::new(300, ErrorKind::Common(common)),
        Error::new(5, ErrorKind::BadPath),
        Error::response_ser_failed(crate::GENERIC_ERROR_SEQ),
    ];
    let path = [ResourceIndex::new(UNib32(2)), ResourceIndex::new(UNib32(9))];
    let mut hold = Hold::<VALUES_LEN, FAILED_LEN>::FREE;
    hold.event = HoldEvent::Lost;
    hold.progress = HoldProgress::Done;
    hold.who = HolderName::cut("bench");
    let mut kept = std::vec![];
    for (error, declared) in errors.iter().zip([true, false, true]) {
        let mut reply = [0; 64];
        let reply = ser_err_event(&mut reply, OWN_SEQ, error.clone()).unwrap();
        let Ok((_, Reply::Failed(error_bytes))) = read_reply(reply) else {
            panic!("not an error");
        };
        hold.keep_failed(&FailedWrite {
            path: RefVec::Slice { slice: &path },
            declared,
            error: RawError(error_bytes),
        });
        kept.push(contract::FailedWrite {
            path: RefVec::Slice { slice: &path },
            declared,
            error: error.clone(),
        });
    }
    assert_eq!(hold.failed_more, 0, "all three fit");
    let record = || contract::HoldRecord {
        event: HoldEvent::Lost,
        who: "bench",
        ago: Millis::new(UVlq32(700)),
        progress: HoldProgress::Done,
        failed: RefVec::Slice { slice: &kept },
        more: ItemCount::new(UNib32(0)),
    };
    let now = Instant::from_micros(700_000);
    let (mut ours, mut theirs) = ([0; 256], [0; 256]);
    let states = [
        (HoldState::Held, contract::HoldState::Held),
        (HoldState::NotHeld, contract::HoldState::NotHeld),
        (
            HoldState::Ended {
                record: hold.record(now),
            },
            contract::HoldState::Ended { record: record() },
        ),
    ];
    for (own, contract) in states {
        let own = own.to_ww_bytes(&mut ours).unwrap();
        assert_eq!(own, contract.to_ww_bytes(&mut theirs).unwrap());
    }
    let terms = HoldTerms {
        required: true,
        keep_going: true,
        time: Millis::new(UNib32(500)),
        time_max: Millis::new(UNib32(900)),
        without_host: WithoutHost::KeepGoing,
    };
    let values = [SafeWrite {
        event: HoldEvent::Closed,
        path: RefVec::Slice { slice: &path },
        value: RefVec::Slice { slice: &[1, 2] },
    }];
    let own = HoldDescription {
        terms: Some(terms),
        holder: Some("bench"),
        last: Some(hold.record(now)),
        values: Listed(RefVec::Slice { slice: &values }),
    };
    let theirs_too = contract::HoldDescription {
        terms: Some(terms),
        holder: Some("bench"),
        last: Some(record()),
        values: RefVec::Slice { slice: &values },
    };
    let own = own.to_ww_bytes(&mut ours).unwrap();
    assert_eq!(own, theirs_too.to_ww_bytes(&mut theirs).unwrap());
}
