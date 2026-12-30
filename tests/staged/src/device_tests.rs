//! The generated server alone: requests in, replies out, what ran in between.

use crate::servers::{Applied, blocking, hosted};
use staged_api::{Duty, LimitError};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::ref_box::RefBox;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{SerializeShrinkWrap, UVlq32, UVlq32Backfill};
use wire_weaver::ww_version::{ApiHash, ApiHashPair};
use ww_client_server::extended::ExtendedKind;
use ww_client_server::mount::{ApiTag, LoadCount};
use ww_client_server::{
    ErrorKindOwned, EventKindOwned, EventOwned, PathKind, Priority, Request, RequestKind, err_seq,
    resource_path,
};
use ww_si::Fixed;

const VOLTAGE: u32 = 0;
const LIMIT: u32 = 1;
const RAMP: u32 = 2;
const DELAY: u32 = 3;
const LEG: u32 = 4;
const LABEL: u32 = 5;
const FAN: u32 = 6;
const DUTY: u32 = 0;
const ENABLED: u32 = 1;

/// `Written`, or the error.
type Answer = Result<(), ww_client_server::ErrorOwned>;

fn bytes(value: &impl SerializeShrinkWrap) -> Vec<u8> {
    value.to_ww_bytes(&mut [0; 256]).unwrap().to_vec()
}

fn request<const N: usize>(path: [u32; N], kind: RequestKind<'_>) -> Vec<u8> {
    let path = resource_path(path);
    bytes(&Request {
        seq: UVlq32Backfill(7),
        priority: Priority::NORMAL.to_wire(),
        context: None,
        path_kind: PathKind::Absolute {
            path: RefVec::Slice { slice: &path },
        },
        kind,
    })
}

fn answer(reply: &[u8]) -> Answer {
    let event = EventOwned::from_ww_bytes_owned(reply).unwrap();
    assert_eq!(event.seq, UVlq32(7));
    let kind = event.result?;
    assert!(matches!(kind, EventKindOwned::Written), "{kind:?}");
    Ok(())
}

/// Serves one request of either server.
trait Serve {
    fn serve(&mut self, request: &[u8]) -> Answer;

    fn write<const N: usize>(
        &mut self,
        path: [u32; N],
        value: &impl SerializeShrinkWrap,
    ) -> Answer {
        let data = bytes(value);
        self.serve(&request(
            path,
            RequestKind::Write {
                data: TailBytes(&data),
            },
        ))
    }

    fn commit<const N: usize>(&mut self, path: [u32; N]) -> Answer {
        self.serve(&request(path, RequestKind::Commit))
    }
}

impl Serve for blocking::Server {
    fn serve(&mut self, request: &[u8]) -> Answer {
        let (mut scratch, mut events) = ([0; 256], [0; 64]);
        let events = BlockingEventBuffer::new_blocking(&mut events);
        let mut out = events.queue();
        answer(
            self.process_request_bytes(request, &mut scratch, &mut out, ())
                .unwrap(),
        )
    }
}

impl Serve for hosted::Server {
    fn serve(&mut self, request: &[u8]) -> Answer {
        let (mut scratch, mut events) = ([0; 256], [0; 64]);
        let events = EventBuffer::<wire_weaver::NoopRawMutex>::new(&mut events);
        let mut out = events.queue();
        let served = self.process_request_bytes(request, &mut scratch, &mut out, ());
        answer(futures_lite::future::block_on(served).unwrap())
    }
}

fn duty(percent: u8) -> Duty {
    Duty::try_new(percent).unwrap()
}

/// The checks both servers pass.
fn commits_in_declaration_order(server: &mut impl Serve, applied: &Applied) {
    // written against the order they are declared in
    server.write([LEG, 1, ENABLED], &true).unwrap();
    server.write([LEG, 1, DUTY], &duty(40)).unwrap();
    server.write([LEG, 0, DUTY], &duty(30)).unwrap();
    server.write([DELAY, 2], &5u8).unwrap();
    server.write([VOLTAGE], &1000u16).unwrap();
    server.write([VOLTAGE], &1200u16).unwrap();
    assert!(applied.take().is_empty());

    server.commit([]).unwrap();
    let expected = [
        "voltage 1200",
        "delay[2] 5",
        "leg[0].duty 30",
        "leg[1].duty 40",
        "leg[1].enabled true",
    ];
    assert_eq!(applied.take(), expected);

    // taken: nothing waits any more
    server.commit([]).unwrap();
    assert!(applied.take().is_empty());
}

#[test]
fn a_commit_applies_what_is_staged() {
    let applied = Applied::default();
    commits_in_declaration_order(&mut blocking::Server::new(applied.clone()), &applied);
    commits_in_declaration_order(&mut hosted::Server::new(applied.clone()), &applied);
}

#[test]
fn a_commit_reaches_only_what_is_under_its_path() {
    let applied = Applied::default();
    let mut server = blocking::Server::new(applied.clone());
    for leg in [0, 1] {
        server.write([LEG, leg, DUTY], &duty(10)).unwrap();
        server.write([LEG, leg, ENABLED], &true).unwrap();
    }
    server.write([VOLTAGE], &1000u16).unwrap();

    server.commit([LEG, 1]).unwrap();
    assert_eq!(applied.take(), ["leg[1].duty 10", "leg[1].enabled true"]);
    server.commit([LEG, 0, ENABLED]).unwrap();
    assert_eq!(applied.take(), ["leg[0].enabled true"]);
    server.commit([LEG]).unwrap();
    assert_eq!(applied.take(), ["leg[0].duty 10"]);
    assert!(!server.staged.is_empty());
    server.staged.clear();
    assert!(server.staged.is_empty());
    server.commit([]).unwrap();
    assert!(applied.take().is_empty());
}

#[test]
fn a_path_without_a_staged_property_is_refused() {
    let mut server = blocking::Server::new(Applied::default());
    for refused in [
        server.commit([FAN]),
        server.commit([FAN, DUTY]),
        server.commit([RAMP]),
        server.commit([LEG, 0, 9]),
        server.commit([LABEL]),
    ] {
        let error = refused.unwrap_err();
        assert_eq!(error.err_seq.0, err_seq::COMMIT_PATH);
        assert!(
            matches!(error.kind, ErrorKindOwned::OperationNotSupported),
            "{error:?}"
        );
    }
}

/// A device that doesn't take commits which name the load of a mount slot answers as for any kind it doesn't know: the
/// commit doesn't run, and what is staged stays there.
#[test]
fn a_commit_for_a_load_is_refused_and_not_run() {
    let applied = Applied::default();
    let mut server = blocking::Server::new(applied.clone());
    server.write([VOLTAGE], &1000u16).unwrap();
    let commit = RequestKind::Commit;
    let in_load = ExtendedKind::InLoad {
        load: LoadCount(1),
        kind: RefBox::new(&commit),
    };
    let for_a_load = RequestKind::Extended {
        op: RefBox::new(&in_load),
    };
    let hash = ApiHashPair {
        no_docs: ApiHash::new(&[1, 2, 3, 4]),
        with_docs: ApiHash::new(&[]),
    };
    let in_mount = ExtendedKind::InMount {
        api: ApiTag::of(&hash).unwrap(),
        kind: RefBox::new(&for_a_load),
    };
    let in_a_slot = RequestKind::Extended {
        op: RefBox::new(&in_mount),
    };
    for kind in [for_a_load.clone(), in_a_slot] {
        let error = server.serve(&request([], kind)).unwrap_err();
        assert!(
            matches!(error.kind, ErrorKindOwned::OperationNotSupported),
            "{error:?}"
        );
        assert!(applied.take().is_empty());
    }
    server.commit([]).unwrap();
    assert_eq!(applied.take(), ["voltage 1000"]);
}

#[test]
fn a_value_out_of_bounds_is_refused_when_staged() {
    let applied = Applied::default();
    let mut server = blocking::Server::new(applied.clone());
    server.write([LEG, 0, DUTY], &101u8).unwrap_err();
    let error = server.write([LEG, 9, DUTY], &duty(1)).unwrap_err();
    assert!(matches!(error.kind, ErrorKindOwned::BadIndex), "{error:?}");
    assert!(server.staged.is_empty());
}

#[test]
fn a_full_array_refuses_another_element() {
    let applied = Applied::default();
    let mut server = blocking::Server::new(applied.clone());
    server.write([LEG, 0, DUTY], &duty(10)).unwrap();
    server.write([LEG, 1, DUTY], &duty(11)).unwrap();
    let error = server.write([LEG, 2, DUTY], &duty(12)).unwrap_err();
    assert_eq!(error.err_seq.0, err_seq::STAGED_FULL);
    assert!(
        matches!(error.kind, ErrorKindOwned::Overloaded),
        "{error:?}"
    );
    server.commit([]).unwrap();
    assert_eq!(applied.take(), ["leg[0].duty 10", "leg[1].duty 11"]);
    server.write([LEG, 2, DUTY], &duty(12)).unwrap();
}

/// Every handler runs, the first error is the answer.
fn first_error_is_the_answer(server: &mut impl Serve, applied: &Applied) {
    server.write([VOLTAGE], &2000u16).unwrap();
    server.write([LIMIT], &1000u16).unwrap();
    server.write([DELAY, 0], &3u8).unwrap();
    let error = server.commit([]).unwrap_err();
    let ErrorKindOwned::UserBytes(user) = error.kind else {
        panic!("{error:?}")
    };
    assert_eq!(
        LimitError::from_ww_bytes(user.as_ref()).unwrap(),
        LimitError::BelowVoltage
    );
    assert_eq!(applied.take(), ["voltage 2000", "delay[0] 3"]);
}

#[test]
fn a_refusing_handler_does_not_stop_the_commit() {
    let applied = Applied::default();
    first_error_is_the_answer(&mut blocking::Server::new(applied.clone()), &applied);
    first_error_is_the_answer(&mut hosted::Server::new(applied.clone()), &applied);
}

#[test]
fn an_element_gone_since_its_write_is_a_bad_index() {
    let applied = Applied::default();
    let mut server = blocking::Server::new(applied.clone());
    server.write([LEG, 0, DUTY], &duty(10)).unwrap();
    server.write([LEG, 2, DUTY], &duty(12)).unwrap();
    server.legs = 2;
    let error = server.commit([]).unwrap_err();
    assert!(matches!(error.kind, ErrorKindOwned::BadIndex), "{error:?}");
    assert_eq!(applied.take(), ["leg[0].duty 10"]);
}

#[test]
fn a_read_answers_the_applied_value() {
    let mut server = blocking::Server::new(Applied::default());
    server.write([VOLTAGE], &1000u16).unwrap();
    assert_eq!(server.voltage, Fixed::new(0));
    server.commit([VOLTAGE]).unwrap();
    assert_eq!(server.voltage, Fixed::new(1000));
    // not staged: applied at once
    server.write([RAMP], &20u16).unwrap();
    assert_eq!(server.ramp, Fixed::new(20));
}

#[test]
fn an_owned_value_waits_on_a_host() {
    let applied = Applied::default();
    let mut server = hosted::Server::new(applied.clone());
    server.write([LABEL], &"idle").unwrap();
    assert!(server.label.is_empty());
    server.commit([LABEL]).unwrap();
    assert_eq!(applied.take(), ["label idle"]);
}
