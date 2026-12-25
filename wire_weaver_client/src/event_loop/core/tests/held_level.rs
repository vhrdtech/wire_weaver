//! Requests that wait while the hold on their level is lost (SRV-118): they would run after the safe state.

use super::send_order::Done;
use super::*;
use crate::client::hold::state::{HoldRegistry, HoldShared, Place};
use std::sync::Arc;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned, UNib32, UVlq32Backfill,
};
use ww_client_server::{PathKindOwned, RequestKindOwned, RequestOwned, ResourceIndex};
use ww_si::Millis;

const TIME: Duration = Duration::from_millis(500);

fn at(place: u32) -> PathKindOwned {
    PathKindOwned::Absolute {
        path: vec![ResourceIndex::new(UNib32(place))],
    }
}

/// The connection's holds, with one at `[0]` taken now.
fn held(p: &mut Pair, now: Instant) -> Place {
    let registry = HoldRegistry::default();
    let mut place = registry.take(at(0), "motor").expect("free");
    let hold = HoldShared::new(at(0), "motor".into(), Millis::new(500), now);
    place.taken(Arc::new(hold));
    p.cmd(now, Command::Holds(registry));
    place
}

/// A write of `value` to the resource `[place]`.
fn write(p: &mut Pair, now: Instant, place: u32, value: u8) -> Done {
    let request = RequestOwned {
        seq: UVlq32Backfill(0),
        priority: Priority::NORMAL.to_wire(),
        context: None,
        path_kind: at(place),
        kind: RequestKindOwned::Write {
            data: TailBytesOwned(vec![value]),
        },
    };
    let (done_tx, done_rx) = oneshot::channel();
    let bytes = request.to_ww_bytes_owned().expect("a request");
    let done_tx = Some((done_tx.into(), Duration::from_secs(5)));
    p.cmd(
        now,
        Command::SendMessage {
            bytes,
            done_tx,
            trace: None,
        },
    );
    done_rx
}

/// The values of the writes sent since the last look.
fn sent(p: &mut Pair) -> Vec<u8> {
    let value = |sent: Sent| {
        let request = RequestOwned::from_ww_bytes_owned(&sent.payload).expect("a request");
        match request.kind {
            RequestKindOwned::Write { data } => data.0[0],
            kind => panic!("{kind:?}"),
        }
    };
    p.take_sent().into_iter().map(value).collect()
}

#[track_caller]
fn assert_lost(mut done: Done) {
    let answer = done.try_recv().expect("answered");
    assert!(
        matches!(answer, Err(crate::Error::HoldLost(_))),
        "{answer:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_write_that_waits_for_a_seq_is_not_sent_after_the_loss() {
    let now = super::now();
    let mut p = Pair::new();
    connect(&mut p, now);
    let _place = held(&mut p, now);
    p.tx.max_seq = 1;
    let _first = write(&mut p, now, 1, 10);
    let on = write(&mut p, now, 0, 11);
    let _beside = write(&mut p, now, 1, 12);
    assert_eq!(sent(&mut p), [10]);

    tokio::time::advance(TIME).await;
    reply(&mut p, super::now(), 1, &[0]);
    assert_eq!(sent(&mut p), [12]);
    assert_lost(on);
}

#[tokio::test(start_paused = true)]
async fn a_write_that_waits_for_the_link_is_not_sent_after_the_loss() {
    let now = super::now();
    let mut p = Pair::new();
    connect_until_link_setup(&mut p, now);
    let _place = held(&mut p, now);
    let on = write(&mut p, now, 0, 11);
    let _beside = write(&mut p, now, 1, 12);

    tokio::time::advance(TIME).await;
    let token = p.tx.token();
    p.feed_from_device(super::now(), &Message::LinkReady { token });
    assert_eq!(sent(&mut p), [12]);
    assert_lost(on);
}

/// A forwarded request asks its sender's check when it goes out, not when it is handed over (the ww hub's holds).
#[test]
fn a_forwarded_request_is_checked_when_it_goes_out() {
    use crate::event_loop::command::{ForwardTag, Forwarded};
    use std::sync::atomic::{AtomicBool, Ordering};
    let now = Instant::now();
    let mut p = Pair::new();
    connect(&mut p, now);
    let mut forwarded = super::send_order::forward_sink(&mut p, now);
    p.tx.max_seq = 1;
    let _first = write(&mut p, now, 1, 10);
    assert_eq!(sent(&mut p), [10]);

    let over = Arc::new(AtomicBool::new(false));
    let mut forward = |tag, value: u8| {
        let over = over.clone();
        let bytes = request_at(Priority::NORMAL, &[1, value]);
        let timeout = Duration::from_secs(1);
        let check = move || {
            if over.load(Ordering::Relaxed) {
                Err(crate::Error::User("the hold is over".into()))
            } else {
                Ok(())
            }
        };
        p.cmd(
            now,
            Command::Forward {
                bytes,
                tag,
                timeout,
                check: Some(Box::new(check)),
            },
        );
    };
    forward(ForwardTag::Answered(1), 11);
    forward(ForwardTag::Answered(2), 12);

    // one goes out while the hold is open, the other one waits until it is over
    reply(&mut p, now, 1, &[0]);
    assert_eq!(p.take_sent().len(), 1);
    over.store(true, Ordering::Relaxed);
    reply(&mut p, now, 1, &[0]);
    assert!(p.take_sent().is_empty());
    let mut failed = vec![];
    while let Ok(event) = forwarded.try_recv() {
        if let Forwarded::Failed { tag, error } = event {
            failed.push((tag, error.to_string()));
        }
    }
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].0, 2);
}
