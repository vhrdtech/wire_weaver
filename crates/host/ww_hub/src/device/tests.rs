//! Observed levels merged from several clients.

use super::*;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver_client::ww_client_server::ResourceIndex;
use wire_weaver_client::ww_client_server::observe::{
    Budget, ObserveEntry, ObserveMode, ObserveRequestOwned,
};
use wire_weaver_client::ww_client_server::ww_si::Micros;

fn entry(index: u32, mode: ObserveMode) -> ObserveEntry {
    ObserveEntry {
        index: ResourceIndex::new(UNib32(index)),
        mode,
    }
}

fn cfg(entries: Vec<ObserveEntry>, patch: bool, budget: Option<u32>) -> ObserveRequestOwned {
    ObserveRequestOwned {
        entries,
        patch,
        budget: budget.map(|b| Budget::new(UNib32(b))),
    }
}

/// Observe settings of several clients: every property anyone observes, the later setting of one wins, the
/// largest budget; a client that leaves or stops takes only its own away.
#[test]
fn observe_merged() {
    let periodic = |us| ObserveMode::Periodic {
        every: Micros::new(UNib32(us)),
    };
    let on_change = ObserveMode::OnChange {
        min: Micros::new(UNib32(0)),
    };
    let mut level = Level::default();
    level.apply(
        1,
        &cfg(
            vec![entry(0, periodic(1000)), entry(2, on_change)],
            false,
            Some(100),
        ),
        1,
    );
    level.apply(
        2,
        &cfg(
            vec![entry(2, periodic(50)), entry(3, on_change)],
            false,
            None,
        ),
        2,
    );
    let m = level.merged();
    assert_eq!(
        m.entries,
        [
            entry(0, periodic(1000)),
            entry(2, periodic(50)),
            entry(3, on_change)
        ]
    );
    assert!(!m.patch);
    assert_eq!(m.budget, Some(Budget::new(UNib32(100))));

    // client 1 patches its property 2 again: later, so it wins
    level.apply(1, &cfg(vec![entry(2, on_change)], true, Some(300)), 3);
    assert_eq!(level.merged().entries[1], entry(2, on_change));
    assert_eq!(level.merged().budget, Some(Budget::new(UNib32(300))));

    assert!(level.remove(1));
    assert_eq!(
        level.merged().entries,
        [entry(2, periodic(50)), entry(3, on_change)]
    );
    // client 2 stops: nothing observed
    level.apply(2, &cfg(vec![], false, None), 4);
    assert!(level.entries.is_empty());
    assert!(level.merged().entries.is_empty());
}
