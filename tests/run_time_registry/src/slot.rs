//! A registry in a mount slot of a small device, driven by hand: what the slot passes on, and what it tells the module.

use wire_weaver::Context;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::series::Series;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_client_server::mount::{MountAnswer, MountRequest};
use ww_client_server::{
    Event, EventKind, PathKind, Priority, Request, RequestKind, ResourceIndex, resource_path,
};
use ww_device::mount::{ModuleCounters, ModuleSlot};
use ww_registry::stream::Stream;
use ww_registry::{FrozenModule, Instant, Millis, Registry};

use crate::device::registry;
use crate::streams::Link;

/// Where the slot's `api` is on the device.
const API: [ResourceIndex; 2] = resource_path([3, 1]);

std::thread_local! {
    /// The time in milliseconds, of the test on this thread.
    static NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn now() -> Instant {
    Instant::from_millis(NOW.get())
}

/// A device with one slot, and its link.
struct Front {
    slot: Box<ModuleSlot<FrozenModule, 128, 256>>,
    link: Link,
}

impl Front {
    fn new(app: Registry) -> Self {
        let app = app.freeze_module(now);
        assert_eq!(app.api().error(), None);
        let mut slot = Box::new(ModuleSlot::new());
        assert!(slot.load(app).is_ok(), "the model is one");
        Front {
            slot,
            link: Link::default(),
        }
    }

    /// Send a request to the item at `below`, `None` for the root: it is answered without an error.
    fn ask(&mut self, below: Option<u32>, kind: RequestKind<'_>) {
        let mut path = API.to_vec();
        path.extend(below.map(|id| ResourceIndex::new(UNib32(id))));
        let request = Request {
            seq: UVlq32Backfill(1),
            priority: Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKind::absolute(&path),
            kind,
        };
        let request = MountRequest {
            request: &request,
            path: &path[API.len()..],
        };
        let mut cx = Context::new(1, (), &mut self.link);
        let MountAnswer::Replied(reply) = self.slot.forward_blocking(&mut cx, &request) else {
            panic!("no reply");
        };
        let event = Event::from_ww_bytes(reply).expect("an event");
        assert!(event.result.is_ok(), "{event:?}");
    }

    fn open(&mut self, id: u32) {
        let open = RequestKind::StreamOpen {
            resume: None,
            max_age: None,
            raw: false,
            args: TailBytes(&[]),
        };
        self.ask(Some(id), open);
    }

    /// The slot's turn at `ms`: the messages the link got.
    fn poll(&mut self, ms: u64) -> Vec<Vec<u8>> {
        NOW.set(ms);
        self.slot.poll_blocking(&mut self.link);
        std::mem::take(&mut self.link.messages)
    }
}

/// The slot takes more bytes in a turn than one message may have: a batch is cut to the message, not to the turn, so
/// a full queue arrives whole.
#[test]
fn full_batches_pass_the_slot() {
    static LEVEL: Stream<f32, 64> = Stream::new();
    let mut app = registry("tank");
    app.stream("level", &LEVEL).batched(Millis::new(0));
    let mut front = Front::new(app);

    front.open(0);
    let expected = Vec::from_iter((0..64u8).map(f32::from));
    assert!(expected.iter().all(|x| LEVEL.push(*x)), "there is room");
    let mut items = vec![];
    for ms in 1..=8 {
        for message in front.poll(ms) {
            let event = Event::from_ww_bytes(&message).expect("an event");
            let Ok(EventKind::StreamItem { path, head, data }) = event.result else {
                panic!("no batch: {message:?}");
            };
            let path = Vec::from_iter(path.iter().map(|id| id.expect("an id").get().0));
            assert_eq!(path, [3, 1, 0]);
            assert_eq!((head.pos, head.lost_units()), (items.len() as u64, 0));
            let batch = Series::<f32>::from_ww_bytes(data.as_slice()).expect("a batch");
            items.extend(batch.iter());
        }
    }
    assert_eq!(items, expected);
    assert_eq!(front.slot.counters(), ModuleCounters::default());
}
