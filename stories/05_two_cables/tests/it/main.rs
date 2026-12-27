//! What the story claims: every command is answered while a cable is cut in the middle of it, no wire fires twice,
//! and a cable that is mended is used again. Two cables and three.

use story_05_two_cables::{BurnWire, run};

async fn a_cable_is_cut_during_each_command<const CABLES: usize>() {
    let report = run::<CABLES>().await.expect("no call fails");
    // the first command on each wire fires it, any later one is refused
    let expected: Vec<bool> = (0..CABLES).map(|cable| cable < 2).collect();
    assert_eq!(report.answers, expected);
    assert!(!report.fired_again, "the mast's wire fired already");
    assert_eq!(report.fired, [BurnWire::Mast, BurnWire::Cradle]);
    assert_eq!(report.burnt, 2);
    assert_eq!(report.seen_down, [true; CABLES], "the board sees each cut");
    assert_eq!(report.works_at_the_end, [true; CABLES]);
}

#[tokio::test(start_paused = true)]
async fn two_cables() {
    a_cable_is_cut_during_each_command::<2>().await;
}

#[tokio::test(start_paused = true)]
async fn three_cables() {
    a_cable_is_cut_during_each_command::<3>().await;
}
