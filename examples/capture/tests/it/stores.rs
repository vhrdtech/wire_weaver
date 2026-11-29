//! The stores of a reliable stream, driven on their own: what a full store does, what a persistent RAM ring and a
//! log on an SD card keep across a reset and a power cut. The book shows the marked sections and the outputs.

use embassy_futures::block_on;
use std::fmt::Write;
use ww_stream::StreamHead;
use ww_stream::store::log::{LogConfig, LogStore, SimSd};
use ww_stream::store::{
    FullPolicy, PersistentRamRing, PushError, RamArea, RamRing, StoreState, StreamStore,
};

/// Event `n`: ten units at position `10 * n`, a 40 byte item.
fn push_event(store: &mut impl StreamStore, n: u64) -> Result<(), String> {
    let head = StreamHead {
        units: 10,
        ..StreamHead::at(10 * n)
    };
    match block_on(store.push(&head, &[n as u8; 40])) {
        Ok(()) => Ok(()),
        Err(PushError::Full) => Err("Full".into()),
        Err(PushError::TooBig) => Err("TooBig".into()),
        Err(PushError::Store(_)) => Err("store error".into()),
    }
}

fn describe(state: &StoreState) -> String {
    format!(
        "oldest {:?}, next {}, dropped units {}",
        state.oldest, state.next, state.dropped_units
    )
}

/// A ring of 256 bytes under each policy, ten events pushed into it.
fn full_policy() -> String {
    let mut out = String::new();
    for policy in [FullPolicy::DropNewest, FullPolicy::DropOldest] {
        // --8<-- [start:ram_ring]
        let mut store = RamRing::<256>::new().with_policy(policy);
        // --8<-- [end:ram_ring]
        writeln!(out, "{policy:?}").expect("writes to a String");
        for n in 0..10 {
            if let Err(e) = push_event(&mut store, n) {
                writeln!(out, "  event {n}: refused, {e}").expect("writes to a String");
            }
        }
        writeln!(out, "  {}", describe(&store.state())).expect("writes to a String");
    }
    out
}

#[test]
fn book_output_full_policy() {
    book_outputs::check("stores/full_policy.txt", &full_policy());
}

/// A persistent ring across a soft reset, and across a power-on.
fn soft_reset() -> String {
    let mut out = String::new();
    // --8<-- [start:persistent_attach]
    let mut area = Box::new(RamArea::<1024>::new());
    let mut store = PersistentRamRing::attach(&mut area).with_policy(FullPolicy::DropOldest);
    // --8<-- [end:persistent_attach]
    writeln!(out, "power-on: {:?}", store.recovery()).expect("writes to a String");
    block_on(store.reset(5)).expect("a RAM ring never fails");
    for n in 0..4 {
        push_event(&mut store, n).expect("room for four");
    }
    writeln!(out, "pushed 4: {}", describe(&store.state())).expect("writes to a String");
    // the RAM is not cleared by a soft reset: a new area holds the old bytes
    let mut kept = Box::new(RamArea::<1024>::new());
    kept.load_image(area.image());
    let mut store = PersistentRamRing::attach(&mut kept);
    writeln!(out, "soft reset: {:?}", store.recovery()).expect("writes to a String");
    writeln!(out, "kept: {}", describe(&store.state())).expect("writes to a String");
    let epoch = store.clock_epoch();
    push_event(&mut store, 4).expect("room");
    let mut buf = [0u8; 128];
    let event = block_on(store.read(40, &mut buf))
        .expect("a RAM ring never fails")
        .expect("the event is there");
    writeln!(
        out,
        "first event after the reset carries clock epoch {:?} (boot epoch {epoch})",
        event
            .head
            .ext
            .and_then(|e| e.clock_epoch)
            .map(|e| e.get().0)
    )
    .expect("writes to a String");
    // garbage in the area, as after a power-on
    let mut garbage = Box::new(RamArea::<1024>::new());
    garbage.load_image(&[0xA5; RamArea::<1024>::SIZE]);
    let store = PersistentRamRing::attach(&mut garbage);
    writeln!(out, "garbage: {:?}", store.recovery()).expect("writes to a String");
    out
}

#[test]
fn book_output_soft_reset() {
    book_outputs::check("stores/soft_reset.txt", &soft_reset());
}

/// A log on a simulated SD card, a power cut during a push, and the mount after it.
fn power_cut() -> String {
    let mut out = String::new();
    // --8<-- [start:log_mount]
    let medium = SimSd::new(512 * 40, 1);
    let config = LogConfig {
        segment_size: 2048,
        policy: FullPolicy::DropNewest,
    };
    // session 1 is used only when the medium holds no log yet
    let mut store: LogStore<_, 512> =
        block_on(LogStore::mount(medium, config, 1)).expect("an empty card mounts");
    // --8<-- [end:log_mount]
    writeln!(out, "first mount: {:?}", store.recovery()).expect("writes to a String");
    for n in 0..5 {
        push_event(&mut store, n).expect("room");
    }
    // the card as it is, and the same card with the power failing in the first write of the next push
    let image = store.into_medium().image();
    // mounting writes too: count its writes first, so the cut falls in the push that follows
    let mounted: LogStore<_, 512> = block_on(LogStore::mount(
        SimSd::from_image(image.clone(), 2),
        config,
        1,
    ))
    .expect("mounts the log of five events");
    let mount_ops = mounted.into_medium().ops();
    let mut medium = SimSd::from_image(image, 2);
    medium.cut_power_at(mount_ops);
    let mut store: LogStore<_, 512> =
        block_on(LogStore::mount(medium, config, 1)).expect("mounts the log of five events");
    let torn = push_event(&mut store, 5);
    writeln!(out, "push during the cut: {torn:?}").expect("writes to a String");
    let image = store.into_medium().image();
    let mut store: LogStore<_, 512> =
        block_on(LogStore::mount(SimSd::from_image(image, 2), config, 1)).expect("mounts again");
    writeln!(out, "after the power cut: {:?}", store.recovery()).expect("writes to a String");
    writeln!(out, "{}", describe(&store.state())).expect("writes to a String");
    let mut buf = [0u8; 128];
    let newest = block_on(store.read(50, &mut buf)).expect("reads");
    writeln!(out, "event 5 read back: {}", newest.is_some()).expect("writes to a String");
    out
}

#[test]
fn book_output_power_cut() {
    book_outputs::check("stores/power_cut.txt", &power_cut());
}
