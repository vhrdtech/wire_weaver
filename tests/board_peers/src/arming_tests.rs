//! One board arms a level of another (SRV-122).

use board_sim::tasks::SimClock;
use ww_device::client::Peer;

/// The generated client, async.
pub mod remote {
    wire_weaver::ww_codegen!(
        arming_api :: Machine for Remote,
        client = "embedded", use_async = true, slot_len = 64,
    );
}

/// A commit goes to the level itself, one path element less than its items have (CLT-14).
#[test]
fn a_level_commits_its_staged_properties() {
    let peer: Peer<2, 64, SimClock> = Peer::with_clock(SimClock::default());
    let machine = remote::Remote::new(&peer);
    drop(machine.commit_staged());
    drop(machine.axis(3).commit_staged());
}
