//! What a device's task does with the calls of programs that arm its levels (SRV-122): what a program that is gone had
//! queued never reaches the device, the end of its level does, and claims of other programs count for an `arm` only.

use std::fmt::{Debug, Write};

use tracing::field::{Field, Visit};
use tracing::span;
use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver_client::internal::LoopbackParams;
use ww_arming::{End, NotArmed};
use ww_client_server::{Event, Request, RequestKind, StreamSideband};
use ww_hub_api::{ClientEntryOwned, DisarmErrorOwned, TellError, TraitIdOwned};

use super::bounds_tests::{Bench, IDS, two_clients};
use super::*;
use crate::arming::tests::{
    ID, ID_BYTES, ID_TEXT, MOTOR, MOUNT, all_calls, api, arm, at_time, disarm, disarmed, granted,
    kept, not_armed, ping, refused, request, told, write_to,
};
use crate::claims::{Instance, NewClaim, Owner, Principal, Resource};
use crate::in_slot::tests::{changed, tagged, tags};

/// A property of the level, and ones beside it: of the program and of the viewer.
const POWER: [u32; 3] = [4, 1, 0];
const PROPERTY: [u32; 1] = [5];
const VIEWERS: [u32; 1] = [6];

fn write(seq: u32, path: &[u32]) -> Vec<u8> {
    write_to(seq, path, Priority::NORMAL)
}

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

/// The device answers the request `tag`.
fn reply(state: &mut State, tag: u64, event: Vec<u8>) {
    let last = true;
    let reply = Forwarded::Reply { tag, event, last };
    state.on_forwarded(reply).unwrap();
}

/// Client 1 sends `request`, and the device answers it with `event`.
fn asks(state: &mut State, request: Vec<u8>, event: Vec<u8>) {
    state.request(1, request).unwrap();
    let tag = answered_tag(&sent(state)[0]);
    reply(state, tag, event);
}

/// A state with clients 1 and 2, the first told the hub of the level [MOTOR].
fn one_told() -> (State, [Arc<TunnelQueue>; 2]) {
    let (mut state, queues) = two_clients();
    let (reply, mut known) = oneshot::channel();
    let tunnels = vec![1];
    let level = told();
    let tell = ToDevice::Tell {
        tunnels,
        level,
        reply,
    };
    state.on_message(tell).unwrap();
    assert!(known.try_recv().unwrap());
    (state, queues)
}

/// ... and armed it.
fn one_armed() -> (State, [Arc<TunnelQueue>; 2]) {
    let (mut state, queues) = one_told();
    asks(&mut state, arm(1), granted(1));
    (state, queues)
}

fn listed(state: &State) -> Vec<Held> {
    state.levels.locked().open()
}

#[test]
fn a_tunnel_that_is_not_open_can_tell_nothing() {
    let (mut state, _queues) = two_clients();
    let (reply, mut known) = oneshot::channel();
    let tunnels = vec![3];
    let level = told();
    let tell = ToDevice::Tell {
        tunnels,
        level,
        reply,
    };
    state.on_message(tell).unwrap();
    assert!(!known.try_recv().unwrap());
}

#[test]
fn queued_requests_are_dropped_before_the_disarm() {
    let (mut state, _queues) = one_told();
    state.request(1, arm(1)).unwrap();
    state.request(1, ping(2)).unwrap();
    state.request(1, write(3, &PROPERTY)).unwrap();
    state.request(1, write(0, &PROPERTY)).unwrap();
    state.request(2, write(2, &PROPERTY)).unwrap();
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
    assert_eq!(
        dropped,
        [true, true, true, true, false],
        "only the program's own"
    );
    let (bytes, tag) = forwarded(end);
    assert!(disarmed(bytes) == (MOTOR.to_vec(), ID, End::Lost));
    assert_eq!(tag, HUB_OWN);
}

fn stream_open(seq: u32) -> Vec<u8> {
    let kind = RequestKindOwned::StreamOpen {
        resume: None,
        max_age: None,
        raw: false,
        args: TailBytesOwned(vec![]),
    };
    request(seq, Priority::LOWEST, &PROPERTY, kind)
}

/// First what is queued goes, then the level, then its streams: the disarm waits for nothing.
#[test]
fn a_gone_programs_streams_close_after_the_disarm() {
    let (mut state, _queues) = one_armed();
    asks(&mut state, stream_open(2), kept(2));
    state.leave(1).unwrap();
    let left = sent(&mut state);
    let first = left
        .iter()
        .position(|command| matches!(command, Command::Forward { .. }));
    let (gone, own) = left.split_at(first.expect("a disarm"));
    assert!(!gone.is_empty(), "what is queued goes first");
    assert_eq!(own.len(), 2);
    let end = forwarded(&own[0]).0;
    assert_eq!(disarmed(end).2, End::Lost);
    let lowest = Request::peek_priority(end).unwrap();
    assert_eq!(lowest, Priority::LOWEST, "behind what is on its way");
    let close = Request::from_ww_bytes(forwarded(&own[1]).0).unwrap();
    let sideband = StreamSideband::Close;
    assert!(matches!(close.kind, RequestKind::StreamSideband { sideband: s } if s == sideband));
}

/// A stream opened before the arm still waits in the hub: it would go out after the end.
#[test]
fn a_queued_stream_open_is_dropped_too() {
    let (mut state, _queues) = one_told();
    state.request(1, stream_open(1)).unwrap();
    let tag = answered_tag(&sent(&mut state)[0]);
    asks(&mut state, arm(2), granted(2));
    state.leave(1).unwrap();
    let dropped = |command: &Command| match command {
        Command::ForwardGone { tags } => tags.contains(&tag),
        _ => false,
    };
    assert!(sent(&mut state).iter().any(dropped));
}

/// The hub after a handover never saw the arm: a ping is enough to know whose level it is.
#[test]
fn a_level_armed_before_a_handover_is_lost_at_once() {
    for answered in [true, false] {
        let (mut state, _queues) = one_told();
        state.request(1, ping(1)).unwrap();
        let tag = answered_tag(&sent(&mut state)[0]);
        if answered {
            reply(&mut state, tag, kept(1));
            assert!(state.out.is_empty(), "the program told the time");
        }
        state.leave(1).unwrap();
        let left = sent(&mut state);
        let (bytes, tag) = forwarded(left.last().expect("an end"));
        assert!(disarmed(bytes) == (MOTOR.to_vec(), ID, End::Lost));
        assert_eq!(tag, HUB_OWN);
    }
}

#[test]
fn a_viewer_leaves_without_a_word() {
    let (mut state, _queues) = one_armed();
    state.leave(2).unwrap();
    assert!(state.out.is_empty());
}

/// Its requests go out as before when it has nothing armed any more, the disarm it asked for among them.
#[test]
fn a_program_that_disarmed_leaves_without_a_word() {
    for seq in [0, 2] {
        let (mut state, _queues) = one_armed();
        state.request(1, disarm(seq, End::Closed)).unwrap();
        let out = sent(&mut state);
        let (bytes, tag) = forwarded(&out[0]);
        assert_eq!(disarmed(bytes).2, End::Closed);
        let (ForwardTag::Answered(tag) | ForwardTag::Unanswered(tag)) = tag;
        assert!(!direct_tags(1).contains(&tag), "it goes out all the same");
        state.leave(1).unwrap();
        assert!(state.out.is_empty());
    }
}

/// The program asks for no answer, but the device may refuse: the hub asks for one itself, and lists the level until then.
#[test]
fn a_disarm_without_a_seq_leaves_the_level_listed_until_the_device_agrees() {
    let (mut state, queues) = one_armed();
    queues[0].take();
    state.request(1, disarm(0, End::Leave)).unwrap();
    assert_eq!(listed(&state).len(), 1, "the device didn't say so yet");
    let tag = answered_tag(&sent(&mut state)[0]);
    reply(&mut state, tag, refused());
    assert_eq!(listed(&state).len(), 1, "it is armed still");

    state.request(1, disarm(0, End::Closed)).unwrap();
    let tag = answered_tag(&sent(&mut state)[0]);
    assert!(state.in_flight_of(1, &[(7, tag)]).is_empty(), "no seq");
    reply(&mut state, tag, kept(1));
    assert!(listed(&state).is_empty());
    assert!(queues[0].is_empty(), "the program asked for no answer");
}

/// The device keeps the level armed, or says nothing, and its program is gone: the hub tells the loss.
#[test]
fn a_disarm_that_failed_behind_its_program_is_followed_by_the_loss() {
    for is_answered in [false, true] {
        let (mut state, _queues) = one_armed();
        state.request(1, disarm(2, End::Leave)).unwrap();
        let tag = answered_tag(&sent(&mut state)[0]);
        state.leave(1).unwrap();
        assert!(state.out.is_empty(), "the device decides");
        if is_answered {
            reply(&mut state, tag, refused());
        } else {
            let error = wire_weaver_client::Error::Timeout;
            let failed = Forwarded::Failed { tag, error };
            state.on_forwarded(failed).unwrap();
        }
        let out = sent(&mut state);
        assert_eq!(out.len(), 1);
        let end = disarmed(forwarded(&out[0]).0);
        assert!(end == (MOTOR.to_vec(), ID, End::Lost));
        reply(&mut state, answered_tag(&out[0]), kept(1));
        assert!(state.out.is_empty(), "told once");
    }
}

#[test]
fn a_person_stops_a_program() {
    let (mut state, queues) = one_armed();
    let id = listed(&state)[0].id;

    let (done, mut ended) = oneshot::channel();
    state.on_message(ToDevice::Disarm { id, done }).unwrap();
    let commands = sent(&mut state);
    assert_eq!(commands.len(), 1, "the program lives: nothing is dropped");
    let end = disarmed(forwarded(&commands[0]).0);
    assert!(end == (MOTOR.to_vec(), ID, End::Stopped));
    let tag = answered_tag(&commands[0]);
    assert!(ended.try_recv().is_err(), "the device didn't say so yet");
    queues[0].take();
    reply(&mut state, tag, kept(1));
    assert_eq!(ended.try_recv().unwrap(), Ok(()));
    assert!(listed(&state).is_empty());
    assert!(
        queues[0].is_empty(),
        "the program hears it at its next ping"
    );

    let (done, mut ended) = oneshot::channel();
    state.on_message(ToDevice::Disarm { id, done }).unwrap();
    let unknown = Err(DisarmErrorOwned::UnknownId);
    assert_eq!(ended.try_recv().unwrap(), unknown);
}

#[test]
fn a_stop_without_an_answer_is_told() {
    let (mut state, _queues) = one_armed();
    let id = listed(&state)[0].id;
    let (done, mut ended) = oneshot::channel();
    state.on_message(ToDevice::Disarm { id, done }).unwrap();
    let tag = answered_tag(&sent(&mut state)[0]);
    let error = wire_weaver_client::Error::Timeout;
    let failed = Forwarded::Failed { tag, error };
    state.on_forwarded(failed).unwrap();
    let no_answer = Err(DisarmErrorOwned::NoAnswer);
    assert_eq!(ended.try_recv().unwrap(), no_answer);
    assert_eq!(listed(&state).len(), 1, "it may be armed still");
}

/// Whether a write of a client that was queued may go out now.
fn goes_out(state: &mut State) -> impl Fn() -> bool + use<> {
    let mut queued = sent(state);
    let Some(Command::Forward { check, .. }) = queued.pop() else {
        panic!("not a forwarded request");
    };
    move || check.as_ref().is_none_or(|check| check().is_ok())
}

/// The level got its safe values while the write waited: it would switch the output on again.
#[tokio::test(start_paused = true)]
async fn a_write_that_waited_while_the_time_ran_out_is_refused() {
    let (mut state, queues) = one_armed();
    state.request(1, write(7, &POWER)).unwrap();
    let on = goes_out(&mut state);
    state.request(1, write(8, &PROPERTY)).unwrap();
    let beside = goes_out(&mut state);
    state.request(2, write(9, &POWER)).unwrap();
    let viewers = goes_out(&mut state);

    // half of the time is over, and a ping starts it again
    tokio::time::advance(Duration::from_millis(300)).await;
    asks(&mut state, ping(2), kept(2));
    tokio::time::advance(Duration::from_millis(300)).await;
    assert!(on(), "the level is still armed");
    tokio::time::advance(Duration::from_millis(200)).await;
    queues[0].take();
    assert!(!on());
    assert!(!queues[0].is_empty(), "the program is told");
    assert!(beside() && viewers(), "not in its level");

    // a new command after the loss, and one after a new arm
    state.request(1, write(10, &POWER)).unwrap();
    assert!(goes_out(&mut state)());
    asks(&mut state, arm(11), granted(11));
    state.request(1, write(12, &POWER)).unwrap();
    assert!(goes_out(&mut state)());
    assert!(!on(), "the new arming is not its");
}

/// The device restarted, or a person stopped the program: the time isn't over, the arming is.
#[tokio::test(start_paused = true)]
async fn a_write_that_waited_while_the_arming_ended_is_refused() {
    let (mut state, _queues) = one_armed();
    state.request(1, write(7, &POWER)).unwrap();
    let on = goes_out(&mut state);
    assert!(on());
    asks(&mut state, ping(2), not_armed(2, NotArmed::UnknownId));
    assert!(!on());

    let (mut state, _queues) = one_armed();
    state.request(1, write(7, &POWER)).unwrap();
    let on = goes_out(&mut state);
    let id = listed(&state)[0].id;
    let (done, _ended) = oneshot::channel();
    state.on_message(ToDevice::Disarm { id, done }).unwrap();
    let tag = answered_tag(&sent(&mut state)[0]);
    assert!(on(), "the device didn't answer yet");
    reply(&mut state, tag, kept(1));
    assert!(!on());
}

/// A write for the module that had the level ends with it, one for the next module is not held up by it.
#[tokio::test(start_paused = true)]
async fn a_write_that_waited_while_its_module_went_is_refused() {
    let in_slot = |request: Vec<u8>, api| tagged(&request, &tags(&[api]));
    let (mut state, _queues) = one_told();
    asks(&mut state, in_slot(arm(1), 1), granted(1));
    state.request(1, in_slot(write(7, &POWER), 1)).unwrap();
    let on = goes_out(&mut state);
    state.request(1, in_slot(write(8, &POWER), 2)).unwrap();
    let next = goes_out(&mut state);
    assert!(on() && next());
    asks(&mut state, in_slot(ping(2), 1), changed(2));
    assert!(!on());
    assert!(next());
}

/// What a program wrote before it disarmed the level itself still goes out, and so does what it writes after.
#[tokio::test(start_paused = true)]
async fn a_write_around_a_disarm_goes_out() {
    let (mut state, _queues) = one_armed();
    state.request(1, write(7, &POWER)).unwrap();
    let off = goes_out(&mut state);
    state.request(1, disarm(8, End::Closed)).unwrap();
    let tag = answered_tag(&sent(&mut state)[0]);
    state.request(1, write(9, &POWER)).unwrap();
    let after = goes_out(&mut state);
    assert!(off() && after());
    reply(&mut state, tag, kept(8));
    assert!(off() && after());
}

/// The PC's own clock stands still while it sleeps, the device's time goes on: right after the wake-up nothing that
/// waited since before goes out.
#[tokio::test(start_paused = true)]
async fn a_write_that_waited_while_the_pc_slept_is_refused() {
    let (mut state, _queues) = one_told();
    let slept = Arc::new(Mutex::new(Duration::ZERO));
    state.levels.locked().sleep_for_test(slept.clone());
    asks(&mut state, arm(1), granted(1));
    state.request(1, write(7, &POWER)).unwrap();
    let on = goes_out(&mut state);
    assert!(on());
    *slept.locked() = Duration::from_millis(499);
    assert!(on(), "a short sleep ends nothing");
    *slept.locked() = Duration::from_secs(3600);
    assert!(!on());
}

/// The program told the hub of [MOTOR].
async fn tell(bench: &Bench, id: u32) {
    let (reply, known) = oneshot::channel();
    let tell = ToDevice::Tell {
        tunnels: vec![id],
        level: told(),
        reply,
    };
    assert!(bench.device.tx.send(tell).is_ok());
    assert!(known.await.unwrap());
}

/// A request of client `id`, handed to the event loop or refused when this returns.
async fn asked(bench: &Bench, id: u32, bytes: Vec<u8>) {
    bench.device.device.request(id, bytes, true).await.unwrap();
}

/// The next request of a program, or because of one, that reached the device.
async fn arrived(bench: &mut Bench) -> Vec<u8> {
    loop {
        let bytes = bench.seen.recv().await.expect("the device runs");
        let request = Request::from_ww_bytes(&bytes).unwrap();
        if !matches!(request.kind, RequestKind::Introspect) {
            return bytes;
        }
    }
}

/// `sent` as the device has it: with another seq.
#[track_caller]
fn assert_same(arrived: &[u8], sent: &[u8]) {
    let rest = |bytes| envelope::split_seq(bytes).unwrap().1.to_vec();
    assert_eq!(rest(arrived), rest(sent));
}

/// Client `id` is gone, and the device's task took note.
async fn gone(bench: &Bench, id: u32) {
    _ = bench.device.tx.send(ToDevice::Leave { id });
    let (reply, tunnels) = oneshot::channel();
    _ = bench.device.tx.send(ToDevice::Tunnels { reply });
    assert!(!tunnels.await.unwrap().contains(&id));
}

/// A loopback test has the link until its echo timeout: requests wait in the hub's event loop.
async fn keep_link_busy(bench: &Bench) {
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
    assert!(bench.device.device.cmd.send(test).await.is_ok());
}

/// The answers client 0 of [IDS] got since the last call: the seq and the error.
fn refusals(bench: &Bench) -> Vec<(u32, String)> {
    let (told, _) = bench.queues[0].take();
    let read = |(_, bytes, _): &(u8, Vec<u8>, bool)| {
        let event = Event::from_ww_bytes(bytes).unwrap();
        let error = event.result.expect_err("refused");
        (event.seq.0, format!("{error:?}"))
    };
    told.iter().map(read).collect()
}

/// The hub has the device's API from here on: `api`, or the empty data of a device without introspection.
async fn api_is(bench: &Bench, api: Option<ApiBundleOwned>) {
    let mut state = bench.device.device.state.lock().await;
    state.introspect = Introspect::Cached(vec![]);
    assert!(state.api.set(api.map(Arc::new)).is_ok());
}

fn viewer() -> Owner {
    Owner {
        principal: Principal::LocalUser,
        instance: Instance::Connection(IDS[1]),
    }
}

/// The viewer claims `path`.
fn claim(bench: &Bench, path: &[u32]) -> u32 {
    let new = NewClaim {
        key: bench.device.device.key.clone(),
        path: path.to_vec(),
        resource: Resource::root(),
        purpose: "test".into(),
        owner: viewer(),
        holder: ClientEntryOwned {
            id: IDS[1],
            pid: 0,
            program: "viewer".into(),
            kind: String::new(),
            user: String::new(),
            host: String::new(),
            instance_id: 0,
            since_ms: 0,
        },
        ttl_s: None,
        lend: false,
    };
    let mut hub = bench.bound.hub.state.locked();
    let claim = hub.claims.claim(new, Instant::now(), 0);
    claim.expect("no other claim").id
}

fn release(bench: &Bench, id: u32) {
    let mut hub = bench.bound.hub.state.locked();
    hub.claims.release(&viewer(), id).expect("its own claim");
}

/// The program's writes wait in the hub's event loop while a loopback test has the link. The device answers no echo:
/// on the paused clock the test gives up as soon as nothing else is left to do, and what waits goes out.
#[tokio::test]
async fn a_gone_programs_queued_writes_never_reach_the_device() {
    let (mut bench, _flood) = Bench::new("arming_queued").await;
    let [program, viewer] = IDS;
    tell(&bench, program).await;
    asked(&bench, program, arm(1)).await;
    assert_same(&arrived(&mut bench).await, &arm(1));

    tokio::time::pause();
    keep_link_busy(&bench).await;
    // one with an answer, one without
    asked(&bench, program, write(2, &PROPERTY)).await;
    asked(&bench, program, write(0, &PROPERTY)).await;
    gone(&bench, program).await;
    asked(&bench, viewer, write(1, &VIEWERS)).await;

    let end = arrived(&mut bench).await;
    let lost = (MOTOR.to_vec(), ID, End::Lost);
    assert!(disarmed(&end) == lost, "the first the device hears");
    let next = arrived(&mut bench).await;
    assert_same(&next, &write(1, &VIEWERS));
    assert!(bench.seen.try_recv().is_err(), "nothing of the program");
}

/// A hub on its way out: the program pings its level through the next one.
#[tokio::test]
async fn a_hub_that_exits_disarms_nothing() {
    let (mut bench, _flood) = Bench::new("arming_exit").await;
    let [program, viewer] = IDS;
    tell(&bench, program).await;
    asked(&bench, program, arm(1)).await;
    arrived(&mut bench).await;
    bench.bound.hub.request_shutdown();
    gone(&bench, program).await;
    asked(&bench, viewer, write(1, &VIEWERS)).await;
    let next = arrived(&mut bench).await;
    assert_same(&next, &write(1, &VIEWERS));
}

/// The write waits in the hub's event loop for the link, and the time of the arming is over before.
#[tokio::test]
async fn a_waiting_write_of_a_lost_level_never_reaches_the_device() {
    let (mut bench, _flood) = Bench::new("arming_waits").await;
    let [program, viewer] = IDS;
    tell(&bench, program).await;
    asked(&bench, program, arm(1)).await;
    arrived(&mut bench).await;
    tokio::time::pause();
    {
        let mut state = bench.device.device.state.lock().await;
        let arms = |p: &Pending| matches!(p.purpose, Purpose::Level(Asked::Arm(..)));
        let waits = state.pending.iter().find(|(_, p)| arms(p));
        let tag = *waits.expect("an arm on its way").0;
        reply(&mut state, tag, granted(1));
    }
    bench.queues[0].take();

    keep_link_busy(&bench).await;
    asked(&bench, program, write(7, &POWER)).await;
    asked(&bench, program, write(0, &POWER)).await;
    asked(&bench, viewer, write(1, &VIEWERS)).await;

    let first = arrived(&mut bench).await;
    assert_same(&first, &write(1, &VIEWERS));
    assert!(bench.seen.try_recv().is_err(), "nothing of the program");
    let told = refusals(&bench);
    assert_eq!(told.len(), 1, "the one that waits for an answer");
    assert_eq!(told[0].0, 7);
    assert!(told[0].1.contains("its arming ended"), "{}", told[0].1);
}

/// A request keeps the state while the device takes nothing: a claim or a lend doesn't wait for it.
#[tokio::test]
async fn a_claim_meets_the_armed_levels_of_a_device_that_takes_nothing() {
    let (mut bench, _flood) = Bench::new("arming_stuck").await;
    let [program, _] = IDS;
    tell(&bench, program).await;
    asked(&bench, program, arm(1)).await;
    arrived(&mut bench).await;
    let device = &bench.device.device;
    let _stuck = device.state.lock().await;
    let seen = device.with_levels(<[_]>::len);
    assert_eq!(seen, 1);
}

/// The same for a level in a mount slot: the arm and a write stop at a claim, a ping and a disarm pass.
#[tokio::test]
async fn claims_judge_requests_into_a_mount_slot_as_plain_ones() {
    let (mut bench, _flood) = Bench::new("arming_slot").await;
    let [program, _] = IDS;
    let in_slot = |request: Vec<u8>| tagged(&request, &tags(&[1]));
    api_is(&bench, Some(api(true))).await;
    tell(&bench, program).await;
    claim(&bench, &MOTOR);
    for passes in [in_slot(ping(1)), in_slot(disarm(2, End::Closed))] {
        asked(&bench, program, passes.clone()).await;
        assert_same(&arrived(&mut bench).await, &passes);
    }
    asked(&bench, program, in_slot(arm(3))).await;
    asked(&bench, program, in_slot(write(4, &POWER))).await;
    let refused = refusals(&bench);
    let seqs: Vec<u32> = refused.iter().map(|(seq, _)| *seq).collect();
    assert_eq!(seqs, [3, 4]);
    assert!(refused.iter().all(|(_, why)| why.contains("InUse")));
    let beside = in_slot(write(5, &PROPERTY));
    asked(&bench, program, beside.clone()).await;
    assert_same(&arrived(&mut bench).await, &beside);
}

/// Another program's claim at, above or under the level: the arm would write there when it ends.
#[tokio::test]
async fn an_arm_stops_at_a_claim() {
    // told or not, where the device's API says what it is
    for (name, is_told) in [("arming_claim", true), ("arming_claim_api", false)] {
        let (mut bench, _flood) = Bench::new(name).await;
        let [program, _] = IDS;
        api_is(&bench, Some(api(true))).await;
        if is_told {
            tell(&bench, program).await;
        }
        let meet: [&[u32]; 4] = [&[], &[4], &MOTOR, &[4, 1, 7]];
        for path in meet {
            let id = claim(&bench, path);
            asked(&bench, program, arm(7)).await;
            asked(&bench, program, arm(0)).await;
            let refused = refusals(&bench);
            assert_eq!(refused.len(), 1, "claimed: {path:?}");
            assert_eq!(refused[0].0, 7);
            assert!(refused[0].1.contains("InUse"), "{}", refused[0].1);
            release(&bench, id);
        }
        let levels = &bench.device.device.levels;
        assert!(levels.locked().is_empty(), "a refused arm is none");
        let beside: [&[u32]; 2] = [&[4, 2], &[5]];
        for path in beside {
            let id = claim(&bench, path);
            asked(&bench, program, arm(8)).await;
            assert_same(&arrived(&mut bench).await, &arm(8));
            release(&bench, id);
        }
    }
}

/// The claim came first and its program let the other one have the level, or the hub is another one since: a ping that
/// a claim refuses would end the arming.
#[tokio::test]
async fn a_ping_and_a_disarm_pass_a_claim() {
    // the first ones after a reconnect can come before what the program tells
    for (name, is_told) in [("arming_ping", true), ("arming_ping_api", false)] {
        let (mut bench, _flood) = Bench::new(name).await;
        let [program, _] = IDS;
        api_is(&bench, Some(api(true))).await;
        if is_told {
            tell(&bench, program).await;
        }
        claim(&bench, &[]);
        for passes in [ping(1), disarm(2, End::Closed)] {
            asked(&bench, program, passes.clone()).await;
            assert_same(&arrived(&mut bench).await, &passes);
        }
        asked(&bench, program, write(3, &POWER)).await;
        let refused = refusals(&bench);
        assert_eq!(refused.len(), 1, "nothing else of the level passes");
        assert_eq!(refused[0].0, 3);
    }
}

/// Nothing says what a call is before its program tells it.
#[tokio::test]
async fn a_device_without_introspection_needs_the_word_of_the_program() {
    let (mut bench, _flood) = Bench::new("arming_no_api").await;
    let [program, _] = IDS;
    api_is(&bench, None).await;
    let id = claim(&bench, &[]);
    asked(&bench, program, ping(1)).await;
    assert!(refusals(&bench)[0].1.contains("InUse"));
    tell(&bench, program).await;
    asked(&bench, program, ping(2)).await;
    assert_same(&arrived(&mut bench).await, &ping(2));
    asked(&bench, program, arm(3)).await;
    assert_eq!(refusals(&bench)[0].0, 3);
    release(&bench, id);
    asked(&bench, program, arm(4)).await;
    assert_same(&arrived(&mut bench).await, &arm(4));
}

/// At a shared time or in a multi request, with a claim or without: the device hears of none.
#[tokio::test]
async fn a_call_for_later_is_refused_at_once() {
    let (mut bench, _flood) = Bench::new("arming_later").await;
    let [program, viewer] = IDS;
    tell(&bench, program).await;
    let trait_at = [MOTOR[0], MOTOR[1], MOUNT];
    let later = |seq| request(seq, Priority::NORMAL, &trait_at, at_time(true, all_calls()));
    let several = |seq| request(seq, Priority::NORMAL, &trait_at, all_calls());
    for is_claimed in [false, true] {
        if is_claimed {
            claim(&bench, &[]);
        }
        for seq in [0, 7] {
            asked(&bench, program, later(seq)).await;
            asked(&bench, program, several(seq)).await;
        }
        let refused = refusals(&bench);
        assert_eq!(refused.len(), 2, "one without a seq is not answered");
        for (seq, why) in refused {
            assert_eq!(seq, 7);
            assert!(why.contains("run only as they arrive"), "{why}");
        }
    }
    assert!(bench.device.device.levels.locked().is_empty());
    asked(&bench, viewer, write(1, &VIEWERS)).await;
    let first = arrived(&mut bench).await;
    assert_same(&first, &write(1, &VIEWERS));
}

fn arming_trait() -> TraitIdOwned {
    TraitIdOwned {
        crate_id: "ww_arming".into(),
        name: "Arming".into(),
        wire: ww_arming::WIRE,
    }
}

/// A connection of the hub's list, without a word about its program.
fn connected(bench: &Bench, id: u32) {
    let client = crate::Client {
        peer_pid: None,
        meta: None,
        since_ms: 0,
    };
    bench.bound.hub.state.locked().clients.insert(id, client);
}

#[tokio::test]
async fn a_wrong_level_is_told_where_the_hub_has_the_api() {
    let (bench, _flood) = Bench::new("arming_tell").await;
    let [program, _] = IDS;
    let hub = &bench.bound.hub;
    let key = bench.device.device.key.as_str();
    let of = arming_trait();
    let wrong = || ToldLevel {
        level: vec![5],
        ..told()
    };
    let no_connection = Err(TellError::NotConnected);
    assert_eq!(hub.tell(program, key, &of, told()).await, no_connection);
    connected(&bench, program);
    assert_eq!(hub.tell(program, key, &of, wrong()).await, Ok(()));
    api_is(&bench, Some(api(true))).await;
    let no_level = Err(TellError::NoSuchLevel);
    assert_eq!(hub.tell(program, key, &of, wrong()).await, no_level);
    assert_eq!(hub.tell(program, key, &of, told()).await, Ok(()));
    assert_eq!(
        hub.tell(program, "inproc:other", &of, told()).await,
        no_connection
    );
    let name = "Disarming".into();
    let other = TraitIdOwned { name, ..of };
    let unknown = Err(TellError::UnknownTrait);
    assert_eq!(hub.tell(program, key, &other, told()).await, unknown);
}

/// The messages of a link, as a capture gets them.
struct Recorder(mpsc::UnboundedSender<Vec<u8>>);

impl ww_tap::Tap for Recorder {
    fn session(&mut self, _: &ww_tap::Session<'_>) {}

    fn frame(&mut self, _: ww_tap::Dir, _: &[u8]) {}

    fn message(&mut self, _: ww_tap::Dir, _: u8, bytes: &[u8]) {
        // a test that is over doesn't look any more
        _ = self.0.send(bytes.to_vec());
    }

    fn link_event(&mut self, _: &ww_tap::LinkEvent<'_>) {}
}

#[tokio::test]
async fn no_capture_has_the_id() {
    let (mut bench, _flood) = Bench::new("arming_capture").await;
    let [program, _] = IDS;
    connected(&bench, program);
    let (tx, mut records) = mpsc::unbounded_channel();
    let source = wire_weaver_client::tap::TapSource::new(move || Box::new(Recorder(tx.clone())));
    let tap = Command::SetTap { tap: Some(source) };
    assert!(bench.device.device.cmd.send(tap).await.is_ok());
    let key = bench.device.device.key.clone();
    let hub = bench.bound.hub.clone();
    let told = hub.tell(program, &key, &arming_trait(), told()).await;
    assert_eq!(told, Ok(()));
    let has_id = |bytes: &[u8]| bytes.windows(8).any(|at| at == ID_BYTES);
    for passes in [arm(1), ping(2)] {
        asked(&bench, program, passes).await;
        assert!(has_id(&arrived(&mut bench).await), "the device gets it");
    }
    gone(&bench, program).await;
    assert!(
        has_id(&arrived(&mut bench).await),
        "in the hub's disarm too"
    );
    let mut recorded = 0;
    while let Ok(bytes) = records.try_recv() {
        assert!(!has_id(&bytes), "{bytes:?}");
        recorded += 1;
    }
    assert!(recorded >= 3, "only {recorded} messages");
}

/// Every log line of the thread, its fields included.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<String>>);

impl Visit for Log {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        writeln!(self.0.locked(), "{field}={value:?}").unwrap();
    }
}

impl tracing::Subscriber for Log {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, span: &span::Attributes<'_>) -> span::Id {
        span.record(&mut self.clone());
        span::Id::from_u64(1)
    }

    fn record(&self, _: &span::Id, values: &span::Record<'_>) {
        values.record(&mut self.clone());
    }

    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut self.clone());
    }

    fn enter(&self, _: &span::Id) {}

    fn exit(&self, _: &span::Id) {}
}

#[tokio::test]
async fn no_log_line_has_the_id() {
    let log = Log::default();
    let _logged = tracing::subscriber::set_default(log.clone());
    let (mut bench, _flood) = Bench::new("arming_log").await;
    let [program, _] = IDS;
    let id = claim(&bench, &[]);
    api_is(&bench, None).await;
    asked(&bench, program, ping(1)).await;
    asked(&bench, program, arm(2)).await;
    release(&bench, id);
    tell(&bench, program).await;
    for passes in [arm(3), ping(4), disarm(5, End::Leave), arm(6)] {
        asked(&bench, program, passes).await;
        arrived(&mut bench).await;
    }
    gone(&bench, program).await;
    assert_eq!(disarmed(&arrived(&mut bench).await).2, End::Lost);
    let log = log.0.locked().clone();
    assert!(log.contains("refused for client"), "{log}");
    assert!(!log.contains(ID_TEXT), "{log}");
}

/// The hub keeps count of the streams for all clients: a close it decided on reaches the device.
#[test]
fn a_stream_close_is_not_the_clients_own() {
    let (mut state, _queues) = two_clients();
    let sideband = StreamSideband::Close;
    let kind = RequestKindOwned::StreamSideband { sideband };
    let close = envelope::request(&PROPERTY, Priority::NORMAL, kind).unwrap();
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
    let open = envelope::request(&PROPERTY, Priority::NORMAL, kind).unwrap();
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
            assert!(matches!(envelope::classify(bytes), Op::StreamClose(s) if s.path == PROPERTY));
            assert_eq!(tag, HUB_OWN);
        }
    }
}
