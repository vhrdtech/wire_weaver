//! A program that is gone with a hold open (SRV-118): what it had queued never reaches the device, the end of its hold
//! does, and the other programs go on.

use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
use wire_weaver_client::internal::LoopbackParams;
use ww_client_server::hold::{HoldEnd, HoldOpOwned, HoldState};
use ww_client_server::{Request, StreamSideband};
use ww_hub_api::EndHoldErrorOwned;

use super::bounds_tests::{Bench, IDS, two_clients};
use super::*;
use crate::holds::tests::{TOKEN, answer, granted, hold, lost, take, write};

/// The level the program holds.
const LEVEL: u32 = 4;
/// The properties the program and the viewer write.
const PROPERTY: u32 = 5;
const VIEWERS: u32 = 6;

/// The commands for the event loop since the last call.
fn sent(state: &mut State) -> Vec<Command> {
    std::mem::take(&mut state.out)
}

#[track_caller]
fn forwarded(command: &Command) -> (&[u8], ForwardTag) {
    match command {
        Command::Forward { bytes, tag, .. } => (bytes.as_slice(), *tag),
        _ => panic!("not a forwarded request"),
    }
}

#[track_caller]
fn answered_tag(command: &Command) -> u64 {
    match forwarded(command).1 {
        ForwardTag::Answered(tag) => tag,
        ForwardTag::Unanswered(_) => panic!("asked without an answer"),
    }
}

/// Client 1 takes the hold and the device grants it.
fn hold_granted(state: &mut State) {
    state.request(1, hold(1, LEVEL, take(TOKEN))).unwrap();
    let tag = answered_tag(&sent(state)[0]);
    let event = granted(1);
    let last = true;
    state
        .on_forwarded(Forwarded::Reply { tag, event, last })
        .unwrap();
}

#[test]
fn queued_requests_are_dropped_before_the_end() {
    let (mut state, _queues) = two_clients();
    state.request(1, hold(1, LEVEL, take(TOKEN))).unwrap();
    state.request(1, write(2, PROPERTY)).unwrap();
    state.request(1, write(0, PROPERTY)).unwrap();
    state.request(2, write(2, PROPERTY)).unwrap();
    let queued = sent(&mut state);
    let tags: Vec<u64> = queued
        .iter()
        .map(|command| match forwarded(command).1 {
            ForwardTag::Answered(tag) | ForwardTag::Unanswered(tag) => tag,
        })
        .collect();

    state.leave(1).unwrap();
    let left = sent(&mut state);
    let (end, gone) = left.split_last().unwrap();
    let is_gone = |tag: &u64| {
        gone.iter().any(|command| match command {
            Command::ForwardGone { tags } => tags.contains(tag),
            _ => panic!("something else before the end"),
        })
    };
    let dropped: Vec<bool> = tags.iter().map(is_gone).collect();
    assert_eq!(dropped, [true, true, true, false], "only the program's own");
    let (bytes, tag) = forwarded(end);
    assert!(lost(bytes).0 == TOKEN);
    assert_eq!(tag, HUB_OWN);
}

/// The hub after a handover never saw the take: a sign of life is enough to know whose hold it is.
#[test]
fn a_hold_from_before_a_handover_is_lost_at_once() {
    for answered in [true, false] {
        let (mut state, _queues) = two_clients();
        let feed = hold(1, LEVEL, HoldOpOwned::Feed { token: TOKEN });
        state.request(1, feed).unwrap();
        let tag = answered_tag(&sent(&mut state)[0]);
        if answered {
            let event = answer(1, &HoldState::Held);
            let last = true;
            state
                .on_forwarded(Forwarded::Reply { tag, event, last })
                .unwrap();
        }
        state.leave(1).unwrap();
        let left = sent(&mut state);
        let (bytes, tag) = forwarded(left.last().expect("an end"));
        assert!(lost(bytes).0 == TOKEN);
        assert_eq!(tag, HUB_OWN);
    }
}

#[test]
fn a_viewer_leaves_without_a_word() {
    let (mut state, _queues) = two_clients();
    hold_granted(&mut state);
    state.leave(2).unwrap();
    assert!(state.out.is_empty());
}

/// Its requests go out as before when it holds nothing any more, the end it asked for among them.
#[test]
fn a_program_that_ended_its_hold_leaves_without_a_word() {
    let (mut state, _queues) = two_clients();
    hold_granted(&mut state);
    let how = HoldEnd::Closed;
    let end = hold(0, LEVEL, HoldOpOwned::End { token: TOKEN, how });
    state.request(1, end).unwrap();
    assert_eq!(forwarded(&sent(&mut state)[0]).1, HUB_OWN);
    state.leave(1).unwrap();
    assert!(state.out.is_empty());
}

/// The hub keeps count of the streams for all clients: a close it decided on reaches the device.
#[test]
fn a_stream_close_is_not_the_clients_own() {
    let (mut state, _queues) = two_clients();
    let sideband = StreamSideband::Close;
    let kind = RequestKindOwned::StreamSideband { sideband };
    let close = envelope::request(&[PROPERTY], Priority::NORMAL, kind).unwrap();
    let (_, rest) = envelope::split_seq(&close).unwrap();
    for seq in [0, 3] {
        state.request(1, envelope::with_seq(seq, rest)).unwrap();
        let (ForwardTag::Answered(tag) | ForwardTag::Unanswered(tag)) =
            forwarded(&sent(&mut state)[0]).1;
        assert!(!direct_tags(1).contains(&tag));
    }
}

/// Its client left, or closed it, before the device answered the open: nobody would close it later.
#[test]
fn a_stream_that_opens_for_nobody_is_closed() {
    let kind = RequestKindOwned::StreamOpen {
        resume: None,
        max_age: None,
        raw: false,
        args: wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned(vec![]),
    };
    let open = envelope::request(&[PROPERTY], Priority::NORMAL, kind).unwrap();
    let (_, rest) = envelope::split_seq(&open).unwrap();
    for is_open in [true, false] {
        let (mut state, _queues) = two_clients();
        state.request(1, envelope::with_seq(1, rest)).unwrap();
        let tag = answered_tag(&sent(&mut state)[0]);
        state.leave(1).unwrap();
        assert!(sent(&mut state).is_empty(), "not known yet");
        if is_open {
            let event = envelope::written(1);
            let last = true;
            let reply = Forwarded::Reply { tag, event, last };
            state.on_forwarded(reply).unwrap();
        } else {
            let error = wire_weaver_client::Error::Timeout;
            let failed = Forwarded::Failed { tag, error };
            state.on_forwarded(failed).unwrap();
        }
        assert!(state.streams.is_empty());
        let out = sent(&mut state);
        assert_eq!(out.len(), usize::from(is_open));
        if let Some(close) = out.first() {
            let (bytes, tag) = forwarded(close);
            assert!(
                matches!(envelope::classify(bytes), Op::StreamClose(s) if s.path == [PROPERTY])
            );
            assert_eq!(tag, HUB_OWN);
        }
    }
}

#[test]
fn a_person_ends_a_holder() {
    let (mut state, _queues) = two_clients();
    hold_granted(&mut state);
    let id = state.holds.locked().list()[0].id;

    let (done, mut ended) = oneshot::channel();
    state.on_message(ToDevice::EndHold { id, done }).unwrap();
    let commands = sent(&mut state);
    assert_eq!(commands.len(), 1, "the holder lives: nothing is dropped");
    assert!(lost(forwarded(&commands[0]).0).0 == TOKEN);
    let tag = answered_tag(&commands[0]);
    assert!(ended.try_recv().is_err(), "the device didn't say so yet");
    let event = answer(1, &HoldState::NotHeld);
    let last = true;
    state
        .on_forwarded(Forwarded::Reply { tag, event, last })
        .unwrap();
    assert_eq!(ended.try_recv().unwrap(), Ok(()));
    assert!(state.holds.locked().list().is_empty());

    let (done, mut ended) = oneshot::channel();
    state.on_message(ToDevice::EndHold { id, done }).unwrap();
    let unknown = Err(EndHoldErrorOwned::UnknownHold);
    assert_eq!(ended.try_recv().unwrap(), unknown);
}

#[test]
fn an_end_without_an_answer_is_told() {
    let (mut state, _queues) = two_clients();
    hold_granted(&mut state);
    let id = state.holds.locked().list()[0].id;
    let (done, mut ended) = oneshot::channel();
    state.on_message(ToDevice::EndHold { id, done }).unwrap();
    let tag = answered_tag(&sent(&mut state)[0]);
    let error = wire_weaver_client::Error::Timeout;
    state
        .on_forwarded(Forwarded::Failed { tag, error })
        .unwrap();
    let no_answer = Err(EndHoldErrorOwned::NoAnswer);
    assert_eq!(ended.try_recv().unwrap(), no_answer);
    assert_eq!(state.holds.locked().list().len(), 1, "it may be open still");
}

/// Whether the hub itself asks for the device's API, as its clock sync does of each device it opens.
fn asks_api(request: &[u8]) -> bool {
    let request = Request::from_ww_bytes(request).unwrap();
    matches!(request.kind, ww_client_server::RequestKind::Introspect)
}

impl Bench {
    /// A request of client `id`, handed to the event loop when this returns.
    async fn request(&self, id: u32, bytes: Vec<u8>) {
        self.device.device.request(id, bytes, true).await.unwrap();
    }

    /// A loopback test has the link until its echo timeout: requests wait in the hub's event loop.
    async fn busy_link(&self) {
        let (progress_tx, _progress) = mpsc::unbounded_channel();
        let test = Command::LoopbackTest {
            test_duration: Duration::from_secs(1),
            packet_size: None,
            params: Box::new(LoopbackParams {
                echo_timeout: Duration::from_secs(1),
                timeouts_in_a_row: 1,
                ..Default::default()
            }),
            progress_tx,
        };
        assert!(self.device.device.cmd.send(test).await.is_ok());
    }

    /// The device, which answers nothing by itself, grants the hold it was asked for.
    async fn grant(&self) {
        let mut state = self.device.device.state.lock().await;
        let holds = |p: &Pending| matches!(p.purpose, Purpose::Hold(Asked::Take(..)));
        let asked = state.pending.iter().find(|(_, p)| holds(p));
        let tag = *asked.expect("a take on its way").0;
        let event = granted(1);
        let last = true;
        state
            .on_forwarded(Forwarded::Reply { tag, event, last })
            .unwrap();
    }

    /// Client `id` is gone, and the device's task took note.
    async fn leave(&self, id: u32) {
        _ = self.device.tx.send(ToDevice::Leave { id });
        let (reply, tunnels) = oneshot::channel();
        _ = self.device.tx.send(ToDevice::Tunnels { reply });
        assert!(!tunnels.await.unwrap().contains(&id));
    }

    /// The next request that reached the device from a program or because of one, and the property it writes: `None` for one about a hold.
    async fn written(&mut self) -> (Vec<u8>, Option<u32>) {
        let mut bytes = self.seen.recv().await.expect("the device runs");
        while asks_api(&bytes) {
            bytes = self.seen.recv().await.expect("the device runs");
        }
        let request = Request::from_ww_bytes(&bytes).unwrap();
        let property = match &request.kind {
            ww_client_server::RequestKind::Write { data } => Some(u32::from(data.0[0])),
            _ => None,
        };
        (bytes, property)
    }
}

/// The program's writes wait in the hub's event loop while a loopback test has the link. The device answers no echo:
/// on the paused clock the test gives up as soon as nothing else is left to do, and what waits goes out.
#[tokio::test]
async fn a_gone_programs_queued_writes_never_reach_the_device() {
    let (mut bench, _flood) = Bench::new("hold_queued").await;
    let [program, viewer] = IDS;
    bench.request(program, hold(1, LEVEL, take(TOKEN))).await;
    assert_eq!(bench.written().await.1, None, "the take");

    tokio::time::pause();
    bench.busy_link().await;
    // one with an answer, one without
    bench.request(program, write(2, PROPERTY)).await;
    bench.request(program, write(0, PROPERTY)).await;
    bench.leave(program).await;
    bench.request(viewer, write(1, VIEWERS)).await;

    let (end, _) = bench.written().await;
    assert!(lost(&end).0 == TOKEN, "the first the device hears");
    assert_eq!(bench.written().await.1, Some(VIEWERS), "it goes on");
    assert!(bench.seen.try_recv().is_err(), "nothing of the program");
}

/// A hub on its way out: the program feeds its hold through the next one.
#[tokio::test]
async fn a_hub_that_exits_ends_no_hold() {
    let (mut bench, _flood) = Bench::new("hold_exit").await;
    let [program, viewer] = IDS;
    bench.request(program, hold(1, LEVEL, take(TOKEN))).await;
    assert_eq!(bench.written().await.1, None, "the take");
    bench.bound.hub.request_shutdown();
    bench.leave(program).await;
    bench.request(viewer, write(1, VIEWERS)).await;
    assert_eq!(bench.written().await.1, Some(VIEWERS), "no end before");
}

/// A stream opened before the take still waits in the hub: it would go out after the end.
#[test]
fn a_queued_stream_open_is_dropped_too() {
    let (mut state, _queues) = two_clients();
    let kind = RequestKindOwned::StreamOpen {
        resume: None,
        max_age: None,
        raw: false,
        args: wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned(vec![]),
    };
    let open = envelope::request(&[PROPERTY], Priority::LOWEST, kind).unwrap();
    let (_, rest) = envelope::split_seq(&open).unwrap();
    state.request(1, envelope::with_seq(1, rest)).unwrap();
    let tag = answered_tag(&sent(&mut state)[0]);
    assert!(!direct_tags(1).contains(&tag), "the hub keeps count of it");
    hold_granted(&mut state);
    state.leave(1).unwrap();
    let dropped = |command: &Command| match command {
        Command::ForwardGone { tags } => tags.contains(&tag),
        _ => false,
    };
    assert!(sent(&mut state).iter().any(dropped));
}

/// A request keeps the state while the device takes nothing: a claim or a lend doesn't wait for it.
#[tokio::test]
async fn a_claim_meets_the_holds_of_a_device_that_takes_nothing() {
    let (mut bench, _flood) = Bench::new("hold_stuck").await;
    let [program, _] = IDS;
    bench.request(program, hold(1, LEVEL, take(TOKEN))).await;
    assert_eq!(bench.written().await.1, None, "the take");
    let device = &bench.device.device;
    let _stuck = device.state.lock().await;
    let seen = device.with_holds(None, |holds| holds.len());
    assert_eq!(seen, 1);
}

/// The hub didn't hear the grant: it asks the device for the terms, once.
#[test]
fn the_time_of_a_hold_known_by_its_feed_is_asked() {
    let (mut state, _queues) = two_clients();
    let feed = || hold(1, LEVEL, HoldOpOwned::Feed { token: TOKEN });
    let held = |state: &mut State| {
        state.request(1, feed()).unwrap();
        let tag = answered_tag(&sent(state)[0]);
        let event = answer(1, &HoldState::Held);
        let last = true;
        state
            .on_forwarded(Forwarded::Reply { tag, event, last })
            .unwrap();
        sent(state)
    };
    let asked = held(&mut state);
    let request = Request::from_ww_bytes(forwarded(&asked[0]).0).unwrap();
    let op = request.kind.hold().expect("about a hold");
    assert!(matches!(op, ww_client_server::hold::HoldOp::Describe));
    assert!(held(&mut state).is_empty(), "asked already");
}

/// Whether a write of client `id` that was queued may go out now.
fn goes_out(state: &mut State) -> impl Fn() -> bool + use<> {
    let mut queued = sent(state);
    let Some(Command::Forward { check, .. }) = queued.pop() else {
        panic!("not a forwarded request");
    };
    move || check.as_ref().is_none_or(|check| check().is_ok())
}

/// The device answers a sign of life of client 1 with `state_of`.
fn fed(state: &mut State, state_of: &HoldState<'_>) {
    let feed = hold(1, LEVEL, HoldOpOwned::Feed { token: TOKEN });
    state.request(1, feed).unwrap();
    let tag = answered_tag(&sent(state)[0]);
    let event = answer(1, state_of);
    let last = true;
    state
        .on_forwarded(Forwarded::Reply { tag, event, last })
        .unwrap();
}

/// The level went to its safe state while the write waited: it would switch the output on again.
#[tokio::test(start_paused = true)]
async fn a_write_that_waited_while_its_hold_ran_out_is_refused() {
    let (mut state, queues) = two_clients();
    hold_granted(&mut state);
    state.request(1, write(7, LEVEL)).unwrap();
    let on = goes_out(&mut state);
    state.request(1, write(8, PROPERTY)).unwrap();
    let beside = goes_out(&mut state);
    state.request(2, write(9, LEVEL)).unwrap();
    let viewers = goes_out(&mut state);

    // half of the time is over, and a sign of life starts it again
    tokio::time::advance(Duration::from_millis(300)).await;
    fed(&mut state, &HoldState::Held);
    tokio::time::advance(Duration::from_millis(300)).await;
    assert!(on(), "the hold goes on");
    tokio::time::advance(Duration::from_millis(200)).await;
    queues[0].take();
    assert!(!on());
    assert!(!queues[0].is_empty(), "the program is told");
    assert!(beside() && viewers(), "not under its hold");

    // a new command after the loss, and one after a new take
    state.request(1, write(10, LEVEL)).unwrap();
    assert!(goes_out(&mut state)());
    hold_granted(&mut state);
    state.request(1, write(11, LEVEL)).unwrap();
    assert!(goes_out(&mut state)());
    assert!(!on(), "the new hold is not its");
}

/// The device restarted, or a person ended the hold: the time isn't over, the hold is.
#[tokio::test(start_paused = true)]
async fn a_write_that_waited_while_its_hold_was_ended_is_refused() {
    let (mut state, _queues) = two_clients();
    hold_granted(&mut state);
    state.request(1, write(7, LEVEL)).unwrap();
    let on = goes_out(&mut state);
    assert!(on());
    fed(&mut state, &HoldState::NotHeld);
    assert!(!on());
}

/// What a program wrote before it ended its hold itself still goes out.
#[tokio::test(start_paused = true)]
async fn a_write_before_an_end_goes_out() {
    let (mut state, _queues) = two_clients();
    hold_granted(&mut state);
    state.request(1, write(7, LEVEL)).unwrap();
    let off = goes_out(&mut state);
    let how = HoldEnd::Closed;
    let end = hold(8, LEVEL, HoldOpOwned::End { token: TOKEN, how });
    state.request(1, end).unwrap();
    assert!(off());
}

/// The same through the hub's event loop: the write waits there for the link, and the hold time is over before.
#[tokio::test]
async fn a_waiting_write_of_a_lost_hold_never_reaches_the_device() {
    let (mut bench, _flood) = Bench::new("hold_waits").await;
    let [program, viewer] = IDS;
    bench.request(program, hold(1, LEVEL, take(TOKEN))).await;
    assert_eq!(bench.written().await.1, None, "the take");
    tokio::time::pause();
    bench.grant().await;
    bench.queues[0].take();

    bench.busy_link().await;
    bench.request(program, write(7, LEVEL)).await;
    bench.request(program, write(0, LEVEL)).await;
    bench.request(viewer, write(1, VIEWERS)).await;

    assert_eq!(bench.written().await.1, Some(VIEWERS), "the first to come");
    assert!(bench.seen.try_recv().is_err(), "nothing of the program");
    let (told, _) = bench.queues[0].take();
    assert_eq!(told.len(), 1, "the one that waits for an answer");
    let event = ww_client_server::Event::from_ww_bytes(&told[0].1).unwrap();
    assert_eq!(event.seq.0, 7);
    let error = format!("{:?}", event.result.expect_err("refused"));
    assert!(error.contains("its hold ended"), "{error}");
}

/// The PC's own clock stands still while it sleeps, the device's hold time goes on: right after the wake-up nothing
/// that waited since before goes out.
#[tokio::test(start_paused = true)]
async fn a_write_that_waited_while_the_pc_slept_is_refused() {
    let (mut state, _queues) = two_clients();
    let slept = Arc::new(Mutex::new(Duration::ZERO));
    state.holds.locked().sleep_for_test(slept.clone());
    hold_granted(&mut state);
    state.request(1, write(7, LEVEL)).unwrap();
    let on = goes_out(&mut state);
    assert!(on());
    *slept.locked() = Duration::from_millis(499);
    assert!(on(), "a short sleep ends no hold");
    *slept.locked() = Duration::from_secs(3600);
    assert!(!on());
}
