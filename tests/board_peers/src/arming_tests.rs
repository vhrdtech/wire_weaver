//! One board arms a level of another (SRV-122).

use board_sim::tasks::SimClock;
use wire_weaver::shrink_wrap::UNib32;
use ww_client_server::ResourceIndex;
use ww_device::client::Peer;

/// The generated client, async.
pub mod remote {
    wire_weaver::ww_codegen!(
        arming_api :: Machine for Remote,
        client = "embedded", use_async = true, slot_len = 64,
    );
}

/// The trait is not the first item of every level, and an array index is part of the path.
#[test]
fn an_arm_path_leads_to_the_trait_in_its_level() {
    let peer: Peer<2, 64, SimClock> = Peer::with_clock(SimClock::default());
    let machine = remote::Remote::new(&peer);
    let numbers = |path: &[ResourceIndex]| path.iter().map(|n| n.get()).collect::<Vec<_>>();
    assert_eq!(numbers(&machine.motor().arm_path()), [0, 0].map(UNib32));
    assert_eq!(numbers(&machine.axis(3).arm_path()), [1, 3, 0].map(UNib32));
    assert_eq!(numbers(&machine.laser().arm_path()), [2, 1].map(UNib32));
}

/// A commit goes to the level itself, one path element less than its items have (CLT-14).
#[test]
fn a_level_commits_its_staged_properties() {
    let peer: Peer<2, 64, SimClock> = Peer::with_clock(SimClock::default());
    let machine = remote::Remote::new(&peer);
    drop(machine.commit_staged());
    drop(machine.axis(3).commit_staged());
}
