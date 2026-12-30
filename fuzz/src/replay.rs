//! The fuzz targets that run on stable as a short smoke run (`cargo test --lib`): their seeds in `seeds/<target>/`, then inputs from a
//! fixed-seed generator.

use std::path::Path;

/// Inputs from the generator per target.
const GENERATED: usize = 2000;

/// xorshift64*: the same inputs on every run.
fn generated(n: usize) -> impl Iterator<Item = Vec<u8>> {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    (0..n).map(move |_| {
        let len = (next() % 2048) as usize;
        (0..len).map(|_| next() as u8).collect()
    })
}

fn seeds(target: &str) -> Vec<Vec<u8>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("seeds")
        .join(target);
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    assert!(!files.is_empty(), "{} has no seeds", dir.display());
    files.iter().map(|f| std::fs::read(f).unwrap()).collect()
}

#[test]
fn framer_keyed() {
    let (mut delivered_split, mut dropped) = (0, 0);
    for input in seeds("framer-keyed")
        .into_iter()
        .chain(generated(GENERATED))
    {
        let outcome = crate::keyed::framer_keyed(&input);
        delivered_split += outcome.delivered_split;
        dropped += outcome.dropped;
    }
    assert!(delivered_split > 0, "no split message was delivered");
    assert!(dropped > 0, "no partial message was evicted or aborted");
}

#[test]
fn client_receive() {
    let mut seen = crate::client::Seen::default();
    for input in seeds("client-receive")
        .into_iter()
        .chain(generated(GENERATED))
    {
        let one = crate::client::receive(&input);
        seen.data += one.data;
        seen.dropped += one.dropped;
    }
    assert!(seen.data > 0, "no link came up");
    assert!(seen.dropped > 0, "nothing was dropped");
}

#[test]
fn uart_line() {
    let (mut intact, mut damaged, mut dropped) = (0, 0, 0);
    for input in seeds("uart-line").into_iter().chain(generated(GENERATED)) {
        let outcome = crate::uart::uart_line(&input);
        intact += outcome.intact;
        damaged += outcome.damaged;
        dropped += outcome.dropped;
    }
    assert!(intact > 0, "no packet arrived untouched");
    assert!(damaged > 0, "the line damaged no packet");
    assert!(dropped > 0, "the decoder dropped nothing");
}

#[test]
fn bus_caller() {
    let mut seen = crate::bus::Seen::default();
    for input in seeds("bus-caller").into_iter().chain(generated(GENERATED)) {
        let one = crate::bus::receive(&input);
        seen.sent += one.sent;
        seen.answers += one.answers;
        seen.overflow += one.overflow;
    }
    assert!(seen.sent > 0 && seen.answers > 0, "{seen:?}");
    assert!(seen.overflow > 0, "no node was left out: {seen:?}");
}

#[test]
fn mount_reload() {
    let mut seen = crate::mount::Seen::default();
    for input in seeds("mount-reload")
        .into_iter()
        .chain(generated(GENERATED))
    {
        let one = crate::mount::reload(&input);
        seen.served += one.served;
        seen.changed += one.changed;
        seen.lost_commits += one.lost_commits;
        seen.same_api += one.same_api;
        seen.served_inside += one.served_inside;
        seen.damaged += one.damaged;
    }
    assert!(seen.served > 0, "{seen:?}");
    assert!(seen.changed > 0, "{seen:?}");
    assert!(seen.lost_commits > 0, "{seen:?}");
    assert!(seen.same_api > 0, "{seen:?}");
    assert!(seen.served_inside > 0, "{seen:?}");
    assert!(seen.damaged > 0, "{seen:?}");
}
