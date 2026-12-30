//! Requests into a mount slot (SRV-129): what the hub shares between its clients, and what it sends itself.

use wire_weaver::shrink_wrap::tail_bytes::{TailBytes, TailBytesOwned};
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrapOwned, RefVec, SerializeShrinkWrap, SerializeShrinkWrapOwned, UNib32,
    UVlq32,
};
use wire_weaver_client::adopt::{LinkResidualOwned, SlotStreamOwned};
use wire_weaver_client::internal::ForwardSink;
use ww_client_server::observe::{ObserveEntry, ObserveMode, ObserveRequestOwned};
use ww_client_server::ww_si::Micros;
use ww_client_server::{Error, Event, EventKind, ResourceIndex, StreamSideband, resource_path};

use super::bounds_tests::two_clients;
use super::*;
use crate::in_slot::tests::{changed, listed, tagged, tags};

/// The `api` of a mount slot.
const API: [u32; 2] = [8, 1];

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

/// What a client writes: `kind` at `path`.
fn request(seq: u32, path: &[u32], kind: RequestKindOwned) -> Vec<u8> {
    let request = envelope::request(path, Priority::NORMAL, kind).unwrap();
    let (_, rest) = envelope::split_seq(&request).unwrap();
    envelope::with_seq(seq, rest)
}

fn event(seq: u32, result: Result<EventKind<'_>, Error<'_>>) -> Vec<u8> {
    let seq = UVlq32(seq);
    let mut buf = [0; 96];
    let event = Event { seq, result };
    event.to_ww_bytes(&mut buf).unwrap().to_vec()
}

/// Stream data at [API].
fn data(seq: u32, bytes: &[u8]) -> Vec<u8> {
    let path = resource_path(API);
    let path = RefVec::Slice { slice: &path };
    let data = TailBytes(bytes);
    event(seq, Ok(EventKind::StreamData { path, data }))
}

fn close(seq: u32) -> Vec<u8> {
    let path = resource_path(API);
    let path = RefVec::Slice { slice: &path };
    let sideband = StreamSideband::Close;
    event(seq, Ok(EventKind::StreamSideband { path, sideband }))
}

/// The messages in the queue of a client.
fn got(queue: &TunnelQueue) -> Vec<Vec<u8>> {
    let (items, _) = queue.take();
    items.into_iter().map(|(_, bytes, _)| bytes).collect()
}

/// Two clients ask for the API in the slot at once. The hub has the device's own API, which is another one, and each
/// client gets the data it asked for, once.
#[test]
fn the_api_in_a_slot_is_asked_for_each_time() {
    let (mut state, queues) = two_clients();
    state.introspect = Introspect::Cached(vec![]);
    let introspect = || request(0, &API, RequestKindOwned::Introspect);
    state.request(1, introspect()).unwrap();
    state.request(2, introspect()).unwrap();
    let asked = sent(&mut state);
    assert_eq!(asked.len(), 2);
    let rest = |bytes: &[u8]| envelope::split_seq(bytes).unwrap().1.to_vec();
    for command in &asked {
        assert_eq!(rest(forwarded(command).0), rest(&introspect()));
    }
    let (mut router, routes, _sink) = wiring();
    *routes.tunnels.locked() = state.tunnels.clone();
    let mut reply = |command: usize, event: Vec<u8>, last| {
        let tag = answered_tag(&asked[command]);
        let reply = Forwarded::Reply { tag, event, last };
        router.forward(reply).unwrap();
    };
    // with the seqs of the device
    reply(0, data(5, &[1]), false);
    reply(1, data(6, &[2]), false);
    reply(0, close(5), true);
    reply(1, close(6), true);
    assert_eq!(got(&queues[0]), [data(0, &[1]), close(0)]);
    assert_eq!(got(&queues[1]), [data(0, &[2]), close(0)]);

    // an empty slot: without a seq the client is told nothing, as by the device
    reply(0, event(5, Err(Error::not_supported(1))), true);
    assert!(queues[0].is_empty());
}

/// One program observes the root level of a mounted API, another one reads that API's introspection data, which comes at
/// the same path and ends with a `Close`: only the reader hears it, with and without a seq, and nobody when the reader
/// left before the end. The level goes on.
#[test]
fn a_level_goes_on_when_another_program_reads_its_api() {
    for (seq, is_gone) in [(5, false), (0, false), (5, true), (0, true)] {
        let (mut state, queues) = two_clients();
        let (mut router, routes, mut sink) = wiring();
        *routes.tunnels.locked() = state.tunnels.clone();
        state.routes = routes;
        asks(&mut state, 1, observe(1, 1, 0), envelope::written(1));
        let introspect = request(seq, &API, RequestKindOwned::Introspect);
        state.request(2, introspect).unwrap();
        // with a seq on the device, so the events don't go to everyone at the path
        let tag = answered_tag(&asked(&mut state));
        heard(&queues);
        if is_gone {
            state.leave(2).unwrap();
        }
        for (event, last) in [(data(9, &[1]), false), (close(9), true)] {
            let reply = Forwarded::Reply { tag, event, last };
            router.forward(reply).unwrap();
            while let Some(forwarded) = sink.try_recv() {
                state.on_forwarded(forwarded).unwrap();
            }
        }
        let expected = match is_gone {
            true => vec![],
            false => vec![data(seq, &[1]), close(seq)],
        };
        assert_eq!(got(&queues[1]), expected, "seq {seq}");
        assert!(queues[0].is_empty(), "seq {seq}: not what it asked for");
        assert_eq!(gets(&mut state, &queues, update(&[1])), [true, false]);
        state.leave(1).unwrap();
        assert!(observed(&asked(&mut state), 1).is_empty());
    }
}

/// A program hands its link over while it reads the introspection data of a mounted API: it asked the device without a
/// seq, and its reader is among the streams handed over. The rest of the data and its `Close` are only its own.
#[test]
fn a_level_goes_on_when_a_reader_of_its_api_is_handed_over() {
    let (mut state, queues) = two_clients();
    hands_over(&mut state, &[1], vec![]);
    asks(&mut state, 2, observe(1, 1, 0), envelope::written(1));
    assert_eq!(gets(&mut state, &queues, data(0, &[1])), [true, false]);
    assert_eq!(gets(&mut state, &queues, close(0)), [true, false]);
    assert_eq!(gets(&mut state, &queues, update(&[1])), [false, true]);
}

/// A stream open at [API], built for `api`.
fn open(seq: u32, api: u8) -> Vec<u8> {
    let kind = RequestKindOwned::StreamOpen {
        resume: None,
        max_age: None,
        raw: false,
        args: TailBytesOwned(vec![]),
    };
    tagged(&request(seq, &API, kind), &tags(&[api]))
}

fn close_of(seq: u32, api: u8) -> Vec<u8> {
    let sideband = StreamSideband::Close;
    let kind = RequestKindOwned::StreamSideband { sideband };
    tagged(&request(seq, &API, kind), &tags(&[api]))
}

/// Observes the property `index` of the level at [API], built for `api`.
fn observe(seq: u32, api: u8, index: u32) -> Vec<u8> {
    let min = Micros::new(UNib32(0));
    let entry = ObserveEntry {
        index: ResourceIndex::new(UNib32(index)),
        mode: ObserveMode::OnChange { min },
    };
    let cfg = Box::new(ObserveRequestOwned {
        entries: vec![entry],
        patch: false,
        budget: None,
    });
    let kind = RequestKindOwned::Observe { cfg };
    tagged(&request(seq, &API, kind), &tags(&[api]))
}

/// A property update of the level at [API].
fn update(bytes: &[u8]) -> Vec<u8> {
    let path = resource_path(API);
    let kind = EventKind::PropertyUpdate {
        path: RefVec::Slice { slice: &path },
        t: None,
        missed: None,
        sample_times: None,
        data: TailBytes(bytes),
    };
    event(0, Ok(kind))
}

/// The only request to the device since the last call.
#[track_caller]
fn asked(state: &mut State) -> Command {
    let mut commands = sent(state);
    assert_eq!(commands.len(), 1);
    commands.remove(0)
}

/// The device answers `command`.
fn answers(state: &mut State, command: &Command, event: Vec<u8>) {
    let tag = answered_tag(command);
    let last = true;
    let reply = Forwarded::Reply { tag, event, last };
    state.on_forwarded(reply).unwrap();
}

/// Client `id` sends `request`, and the device answers it with `event`.
#[track_caller]
fn asks(state: &mut State, id: u32, request: Vec<u8>, event: Vec<u8>) {
    state.request(id, request).unwrap();
    let command = asked(state);
    answers(state, &command, event);
}

/// Which of the two clients got something since the last call.
fn heard(queues: &[Arc<TunnelQueue>; 2]) -> [bool; 2] {
    [&queues[0], &queues[1]].map(|queue| !got(queue).is_empty())
}

/// Who gets an event of the device.
fn gets(state: &mut State, queues: &[Arc<TunnelQueue>; 2], event: Vec<u8>) -> [bool; 2] {
    heard(queues);
    state.on_forwarded(Forwarded::Event(event)).unwrap();
    heard(queues)
}

/// The observe in `command`: the properties, and the tags are the ones of `api`.
#[track_caller]
fn observed(command: &Command, api: u8) -> Vec<u32> {
    let Op::Observe(spot, cfg) = envelope::classify(forwarded(command).0) else {
        panic!("no observe");
    };
    assert_eq!((spot.path, spot.tags), (API.to_vec(), tags(&[api])));
    let indices = cfg.entries.iter().map(|entry| entry.index.get().0);
    indices.collect()
}

#[track_caller]
fn assert_closes(command: &Command, api: u8) {
    let Op::StreamClose(spot) = envelope::classify(forwarded(command).0) else {
        panic!("no close");
    };
    assert_eq!((spot.path, spot.tags), (API.to_vec(), tags(&[api])));
}

/// Programs of the same API share a stream in a slot, and the hub closes it there.
#[test]
fn a_stream_in_a_slot_is_shared_by_programs_of_one_api() {
    let (mut state, queues) = two_clients();
    asks(&mut state, 1, open(1, 1), envelope::written(1));
    state.request(2, open(1, 1)).unwrap();
    assert!(sent(&mut state).is_empty(), "answered by the hub");
    assert_eq!(heard(&queues), [true, true]);
    assert_eq!(gets(&mut state, &queues, data(0, &[1])), [true, true]);
    state.request(1, close_of(2, 1)).unwrap();
    assert!(sent(&mut state).is_empty(), "the other one reads it");
    state.leave(2).unwrap();
    let close = asked(&mut state);
    assert_closes(&close, 1);
    assert_eq!(forwarded(&close).1, HUB_OWN);
}

/// Another module was mounted, and the hub didn't hear of it: the program of the new one gets its stream, the old one
/// is refused.
#[test]
fn a_stream_goes_to_the_program_of_the_mounted_api() {
    let (mut state, queues) = two_clients();
    asks(&mut state, 1, open(1, 1), envelope::written(1));
    asks(&mut state, 2, open(1, 2), envelope::written(1));
    assert_eq!(gets(&mut state, &queues, data(0, &[1])), [false, true]);
    asks(&mut state, 1, open(2, 1), changed(2));
    assert_eq!(got(&queues[0]), [changed(2)]);
    assert_eq!(gets(&mut state, &queues, data(0, &[2])), [false, true]);
    // the old one's close is not the new one's
    asks(&mut state, 1, close_of(3, 1), changed(3));
    assert_eq!(gets(&mut state, &queues, data(0, &[3])), [false, true]);
    state.leave(2).unwrap();
    assert_closes(&asked(&mut state), 2);
}

/// The program of a module that is gone, or not there yet, takes nothing from the others.
#[test]
fn a_refused_stream_leaves_the_shared_one_alone() {
    let (mut state, queues) = two_clients();
    asks(&mut state, 1, open(1, 1), envelope::written(1));
    asks(&mut state, 2, open(1, 2), changed(1));
    assert_eq!(gets(&mut state, &queues, data(0, &[1])), [true, false]);
    state.leave(2).unwrap();
    assert!(sent(&mut state).is_empty());
    state.leave(1).unwrap();
    assert_closes(&asked(&mut state), 1);
}

/// Both opens are on their way, and the device answers the one of the mounted API last or first.
#[test]
fn streams_of_two_apis_opened_at_once_go_to_the_right_one() {
    for is_old_first in [true, false] {
        let (mut state, queues) = two_clients();
        state.request(1, open(1, 1)).unwrap();
        let old = asked(&mut state);
        state.request(2, open(1, 2)).unwrap();
        let new = asked(&mut state);
        if is_old_first {
            answers(&mut state, &old, changed(1));
            answers(&mut state, &new, envelope::written(1));
        } else {
            answers(&mut state, &new, envelope::written(1));
            answers(&mut state, &old, changed(1));
        }
        assert_eq!(gets(&mut state, &queues, data(0, &[1])), [false, true]);
        state.leave(1).unwrap();
        assert!(sent(&mut state).is_empty());
        state.leave(2).unwrap();
        assert_closes(&asked(&mut state), 2);
    }
}

/// Its client left before the answer: nobody would close the stream later.
#[test]
fn a_stream_of_the_mounted_api_that_opens_for_nobody_is_closed() {
    let (mut state, _queues) = two_clients();
    asks(&mut state, 1, open(1, 1), envelope::written(1));
    state.request(2, open(1, 2)).unwrap();
    let new = asked(&mut state);
    state.leave(2).unwrap();
    assert!(sent(&mut state).is_empty(), "not known yet");
    answers(&mut state, &new, envelope::written(1));
    assert_closes(&asked(&mut state), 2);
    assert!(state.streams.is_empty(), "the old one is over too");
}

/// Two programs of the new module open a stream at once while the hub knows the old one's: the device is asked once, a
/// second open would start the stream again for the first program.
#[test]
fn programs_of_the_new_api_that_open_at_once_share_the_stream() {
    let opens = || {
        let (mut state, queues) = two_clients();
        let third = TunnelQueue::new();
        let join = ToDevice::Join {
            id: 3,
            queue: third.clone(),
            joined: oneshot::channel().0,
        };
        state.on_message(join).unwrap();
        asks(&mut state, 1, open(1, 1), envelope::written(1));
        state.request(2, open(1, 2)).unwrap();
        let new = asked(&mut state);
        state.request(3, open(1, 2)).unwrap();
        assert!(sent(&mut state).is_empty(), "waits for the answer");
        heard(&queues);
        (state, queues, third, new)
    };
    let (mut state, queues, third, new) = opens();
    answers(&mut state, &new, envelope::written(1));
    assert!(sent(&mut state).is_empty(), "answered by the hub");
    assert_eq!(got(&third), [envelope::written(1)]);
    assert_eq!(gets(&mut state, &queues, data(0, &[1])), [false, true]);
    assert_eq!(got(&third), [data(0, &[1])]);

    // the old stream ended meanwhile
    let (mut state, queues, third, new) = opens();
    gets(&mut state, &queues, close(0));
    state.request(3, open(2, 2)).unwrap();
    assert!(sent(&mut state).is_empty(), "waits for the same answer");
    answers(&mut state, &new, envelope::written(1));
    assert_eq!(got(&third).len(), 2);

    // refused: the next one asks the device itself
    let (mut state, _queues, third, new) = opens();
    answers(&mut state, &new, changed(1));
    let next = asked(&mut state);
    answers(&mut state, &next, changed(1));
    assert_eq!(got(&third), [changed(1)]);

    // the first one closes it again before the answer: the next one's open goes out after that close
    let (mut state, _queues, _third, _new) = opens();
    state.request(2, close_of(2, 2)).unwrap();
    let commands = sent(&mut state);
    assert_eq!(commands.len(), 2);
    assert_closes(&commands[0], 2);
    let next = envelope::classify(forwarded(&commands[1]).0);
    assert!(matches!(next, Op::StreamOpen(spot) if spot.tags == tags(&[2])));

    // the one that waits closes it: its open is over too
    let (mut state, _queues, third, new) = opens();
    state.request(3, close_of(2, 2)).unwrap();
    assert_eq!(got(&third), [envelope::written(1), envelope::written(2)]);
    answers(&mut state, &new, envelope::written(1));
    state.leave(2).unwrap();
    assert_closes(&asked(&mut state), 2);

    // nobody waits any more
    let (mut state, _queues, third, new) = opens();
    state.leave(3).unwrap();
    answers(&mut state, &new, envelope::written(1));
    assert!(sent(&mut state).is_empty() && third.is_empty());
}

/// The device ends a stream while its client opens it again and another one waits for that answer: the open goes on
/// for both.
#[test]
fn a_stream_that_ends_during_a_reopen_is_opened_for_all() {
    let reopens = || {
        let (mut state, queues) = two_clients();
        asks(&mut state, 1, open(1, 1), envelope::written(1));
        state.request(1, open(2, 1)).unwrap();
        let reopen = asked(&mut state);
        state.request(2, open(1, 1)).unwrap();
        assert!(sent(&mut state).is_empty(), "waits for the answer");
        assert_eq!(gets(&mut state, &queues, close(0)), [true, false]);
        (state, queues, reopen)
    };
    let (mut state, queues, reopen) = reopens();
    answers(&mut state, &reopen, envelope::written(1));
    assert_eq!(heard(&queues), [true, true], "both opens are answered");
    assert_eq!(gets(&mut state, &queues, data(0, &[1])), [true, true]);
    state.leave(1).unwrap();
    assert!(sent(&mut state).is_empty(), "the other one reads it");
    state.leave(2).unwrap();
    assert_closes(&asked(&mut state), 1);

    // refused: the one that waited asks the device itself
    let (mut state, queues, reopen) = reopens();
    answers(&mut state, &reopen, event(1, Err(Error::not_supported(1))));
    let next = asked(&mut state);
    answers(&mut state, &next, envelope::written(1));
    assert_eq!(gets(&mut state, &queues, data(0, &[1])), [false, true]);

    // both left before the answer
    let (mut state, _queues, reopen) = reopens();
    state.leave(1).unwrap();
    state.leave(2).unwrap();
    assert!(sent(&mut state).is_empty(), "not known yet");
    answers(&mut state, &reopen, envelope::written(1));
    assert_closes(&asked(&mut state), 1);
    assert!(state.streams.is_empty());
}

/// Programs of one API observe a level together, and the hub's own observes are for the slot too.
#[test]
fn a_level_in_a_slot_is_observed_for_programs_of_one_api() {
    let (mut state, queues) = two_clients();
    asks(&mut state, 1, observe(1, 1, 0), envelope::written(1));
    state.request(2, observe(1, 1, 3)).unwrap();
    let both = asked(&mut state);
    assert_eq!(observed(&both, 1), [0, 3]);
    answers(&mut state, &both, envelope::written(1));
    assert_eq!(gets(&mut state, &queues, update(&[1])), [true, true]);
    state.leave(1).unwrap();
    let rest = asked(&mut state);
    assert_eq!(observed(&rest, 1), [3]);
    assert_eq!(forwarded(&rest).1, HUB_OWN);
}

/// What programs of another API observe is not mixed in, and only those of the mounted one get the values.
#[test]
fn a_level_is_observed_for_the_programs_of_the_mounted_api() {
    let (mut state, queues) = two_clients();
    asks(&mut state, 1, observe(1, 1, 0), envelope::written(1));
    state.request(2, observe(1, 2, 3)).unwrap();
    let new = asked(&mut state);
    assert_eq!(observed(&new, 2), [3]);
    answers(&mut state, &new, envelope::written(1));
    assert_eq!(gets(&mut state, &queues, update(&[1])), [false, true]);

    // refused, also where the program doesn't ask for an answer
    for seq in [2, 0] {
        asks(&mut state, 1, observe(seq, 1, 0), changed(1));
        assert_eq!(heard(&queues), [seq != 0, false]);
        assert_eq!(gets(&mut state, &queues, update(&[2])), [false, true]);
    }
    state.leave(1).unwrap();
    assert!(sent(&mut state).is_empty());
    state.leave(2).unwrap();
    assert!(observed(&asked(&mut state), 2).is_empty());
}

/// A program of the old module observes again: until the device refuses it, it gets nothing of the mounted one.
#[test]
fn an_unanswered_observe_gets_no_values_of_another_api() {
    let (mut state, queues) = two_clients();
    asks(&mut state, 2, observe(1, 2, 3), envelope::written(1));
    state.request(1, observe(1, 1, 0)).unwrap();
    let old = asked(&mut state);
    assert_eq!(gets(&mut state, &queues, update(&[1])), [false, true]);
    answers(&mut state, &old, changed(1));
    assert_eq!(gets(&mut state, &queues, update(&[2])), [false, true]);

    // the module of client 1 is back: its values go to it from the answer on
    state.request(1, observe(2, 1, 0)).unwrap();
    let back = asked(&mut state);
    answers(&mut state, &back, envelope::written(2));
    assert_eq!(gets(&mut state, &queues, update(&[3])), [true, false]);

    // handed over: it was observed there
    let (mut state, queues) = two_clients();
    hands_over(&mut state, &[], vec![observe(0, 1, 3)]);
    state.request(2, observe(1, 2, 4)).unwrap();
    assert_eq!(gets(&mut state, &queues, update(&[1])), [true, false]);
}

/// The answer to an older observe says nothing about the ones after it: the module can have come between them.
#[test]
fn a_late_answer_ends_no_newer_observe() {
    let (mut state, queues) = two_clients();
    state.request(1, observe(1, 1, 0)).unwrap();
    let old = asked(&mut state);
    state.request(2, observe(1, 2, 3)).unwrap();
    let new = asked(&mut state);
    answers(&mut state, &old, envelope::written(1));
    answers(&mut state, &new, envelope::written(1));
    assert_eq!(gets(&mut state, &queues, update(&[1])), [false, true]);
}

/// Client 1 hands its link over, as it arrives at the hub: a plain stream at `[7]`, the stream at [API] open in each of
/// `apis`, and what it observes.
fn hands_over(state: &mut State, apis: &[u8], observed: Vec<Vec<u8>>) {
    let in_slot = |api: &u8| SlotStreamOwned {
        path: API.to_vec(),
        tags: listed(tags(&[*api])),
    };
    let link = LinkResidualOwned {
        token: 7,
        device_info: vec![],
        ping_in_ms: 1000,
        last_rx_ms_ago: 3,
        next_seq: 5,
        max_seq: 1024,
        in_flight: vec![],
        full_only: vec![],
        streams: vec![vec![7]],
        observed,
        streams_in_slots: apis.iter().map(in_slot).collect(),
    };
    let bytes = link.to_ww_bytes_owned().unwrap();
    let link = LinkResidualOwned::from_ww_bytes_owned(&bytes).unwrap();
    state.goes_on_with(1, link);
    assert!(sent(state).is_empty(), "the device hears nothing of it");
}

/// The closes among what was sent since the last call, sorted by their path.
fn closed(state: &mut State) -> Vec<(Vec<u32>, Tags)> {
    let commands = sent(state);
    let spots =
        commands
            .iter()
            .filter_map(|command| match envelope::classify(forwarded(command).0) {
                Op::StreamClose(spot) => Some((spot.path, spot.tags)),
                _ => None,
            });
    let mut spots: Vec<_> = spots.collect();
    spots.sort_by(|a, b| a.0.cmp(&b.0));
    spots
}

/// The program that handed its link over leaves: the closes reach the device with the tag of the slot, and without
/// one outside a slot.
#[test]
fn a_stream_handed_over_is_closed_with_its_tag() {
    let (mut state, _queues) = two_clients();
    hands_over(&mut state, &[1], vec![]);
    state.leave(1).unwrap();
    let plain = (vec![7], Tags::default());
    assert_eq!(closed(&mut state), [plain, (API.to_vec(), tags(&[1]))]);
}

/// A program of the same API reads the stream that was handed over, one of another API doesn't.
#[test]
fn a_stream_handed_over_is_shared_by_programs_of_its_api() {
    let (mut state, queues) = two_clients();
    hands_over(&mut state, &[1], vec![]);
    asks(&mut state, 2, open(1, 2), changed(1));
    assert_eq!(gets(&mut state, &queues, data(0, &[1])), [true, false]);
    asks(&mut state, 2, open(2, 1), envelope::written(2));
    assert_eq!(gets(&mut state, &queues, data(0, &[2])), [true, true]);
    state.request(1, close_of(1, 1)).unwrap();
    assert!(sent(&mut state).is_empty(), "the other one reads it");
    state.leave(2).unwrap();
    assert_closes(&asked(&mut state), 1);
}

/// The holder still had a handle of a module that is gone: the hub can't tell which one the device has open, and
/// closes both. The device refuses the wrong one.
#[test]
fn a_stream_handed_over_for_two_apis_is_closed_in_both() {
    let both = [(API.to_vec(), tags(&[1])), (API.to_vec(), tags(&[2]))];
    let (mut state, _queues) = two_clients();
    hands_over(&mut state, &[1, 2], vec![]);
    state.leave(1).unwrap();
    assert_eq!(closed(&mut state)[1..], both);

    // the old handle goes first, then the program
    let (mut state, queues) = two_clients();
    hands_over(&mut state, &[1, 2], vec![]);
    asks(&mut state, 1, close_of(1, 1), changed(1));
    assert_eq!(gets(&mut state, &queues, data(0, &[1])), [true, false]);
    state.leave(1).unwrap();
    assert_eq!(closed(&mut state)[1..], [(API.to_vec(), tags(&[2]))]);
}

/// Opening the stream again for the module that is gone is refused: the other one stays open, and is closed when the
/// program left meanwhile.
#[test]
fn a_refused_reopen_leaves_the_stream_handed_over() {
    let (mut state, queues) = two_clients();
    hands_over(&mut state, &[1, 2], vec![]);
    asks(&mut state, 1, open(1, 1), changed(1));
    assert_eq!(gets(&mut state, &queues, data(0, &[1])), [true, false]);

    let (mut state, _queues) = two_clients();
    hands_over(&mut state, &[1, 2], vec![]);
    state.request(1, open(1, 1)).unwrap();
    let reopen = asked(&mut state);
    state.leave(1).unwrap();
    assert_eq!(closed(&mut state), [(vec![7], Tags::default())]);
    answers(&mut state, &reopen, changed(1));
    assert_closes(&asked(&mut state), 2);
}

/// What a program observed in a slot goes on with its tag.
#[test]
fn a_level_handed_over_is_observed_in_its_api() {
    let (mut state, _queues) = two_clients();
    hands_over(&mut state, &[], vec![observe(0, 1, 3)]);
    asks(&mut state, 2, observe(1, 2, 4), changed(1));
    state.request(2, observe(2, 1, 5)).unwrap();
    assert_eq!(observed(&asked(&mut state), 1), [3, 5]);
}
