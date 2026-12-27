//! Another window, for another bit rate, while frames are in flight, and frames with bytes of their own on each bus.

use std::cell::RefCell;
use std::future::Future;
use std::num::NonZeroU32;
use std::rc::Rc;

use embassy_futures::select::select;
use wire_weaver::Priority;
use ww_can_sim::{BitRate, Bus, BusConfig, Crystal, Driver, Node, NodeConfig};
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::{CopyWindow, Majority, OwnBytes, RedundantCan, Stop};
use ww_device::can::{CanRx, CanRxFrame, CanTx, TxStamp};
use ww_framer::can::CanHeadBits;
use ww_link::CanFraming;
use ww_link::can::{ALL, CanNodeId, CanTransmitter};

use crate::station::{WINDOW, ms, run, us};

type Can<const BUSES: usize> = RedundantCan<NoopRawMutex, Driver, Crystal, BUSES>;

const K125: NonZeroU32 = NonZeroU32::new(125_000).unwrap();

/// Buses, a node on all of them, and a sender on each that is not redundant.
struct Setting<const BUSES: usize> {
    buses: [Bus; BUSES],
    nodes: [Node; BUSES],
    others: [Node; BUSES],
    is_stamped: bool,
}

impl<const BUSES: usize> Setting<BUSES> {
    fn new(is_stamped: bool) -> Self {
        let first = Bus::new(BusConfig::classic(BitRate::M1));
        let buses = core::array::from_fn(|bus| match bus {
            0 => first.clone(),
            _ => first.beside(BusConfig::classic(BitRate::M1)),
        });
        let attach = |bus: &Bus| {
            bus.attach(NodeConfig {
                rx_fifo_len: 31,
                ..NodeConfig::default()
            })
        };
        Setting {
            nodes: buses.each_ref().map(attach),
            others: buses.each_ref().map(attach),
            buses,
            is_stamped,
        }
    }

    fn drivers(&self) -> [Driver; BUSES] {
        self.nodes.each_ref().map(|node| {
            let driver = Driver::new(node.clone());
            match self.is_stamped {
                true => driver.with_crystal(self.crystal()),
                false => driver,
            }
        })
    }

    fn crystal(&self) -> Crystal {
        Crystal::new(&self.buses[0], ms(7), 0)
    }

    fn can(&self) -> Can<BUSES> {
        RedundantCan::new(self.drivers(), self.crystal(), WINDOW)
    }

    /// Runs `test` while the receiving half of `can` fills the list it is given.
    async fn receiving<Y: Future<Output = ()>>(
        &self,
        can: &Can<BUSES>,
        test: impl FnOnce(Rc<RefCell<Vec<u8>>>) -> Y,
    ) {
        let got = Rc::new(RefCell::new(Vec::new()));
        let (_, mut rx) = can.split::<_, 63, 8>(self.drivers());
        let receive = async {
            let mut buf = [0; 8];
            loop {
                rx.receive(&mut buf).await.expect("the driver doesn't fail");
                got.borrow_mut().push(buf[0]);
            }
        };
        select(receive, test(got.clone())).await;
    }
}

/// The frames of a node with id 2.
fn link() -> CanTransmitter<CanFraming> {
    CanTransmitter::new(CanNodeId::new(2).unwrap())
}

fn next_id(link: &mut CanTransmitter<CanFraming>) -> u32 {
    link.next_id(ALL, CanHeadBits::default(), Priority::NORMAL)
        .to_raw()
}

async fn say(node: &Node, id: u32, byte: u8) {
    let mut driver = Driver::new(node.clone());
    driver.send(id, &[byte], None).await.unwrap();
}

async fn received_frames_are_dropped_once<const BUSES: usize>(is_stamped: bool) {
    let setting = &Setting::<BUSES>::new(is_stamped);
    let can = &setting.can();
    let mut link = link();
    // wait in the receive queues, more on the last bus than on the others
    for byte in 0..5 {
        let id = next_id(&mut link);
        for (bus, node) in setting.others.iter().enumerate() {
            if byte < 2 || bus + 1 == BUSES {
                say(node, id, byte).await;
            }
        }
    }
    setting.buses[0].sleep(ms(5)).await;
    can.set_window(CopyWindow::classic(K125));
    setting
        .receiving(can, |got| async move {
            setting.buses[0].sleep(ms(5)).await;
            assert!(got.borrow().is_empty(), "from before the change");
            for byte in 5..8 {
                let id = next_id(&mut link);
                for node in &setting.others {
                    say(node, id, byte).await;
                }
                setting.buses[0].sleep(ms(1)).await;
            }
            assert_eq!(*got.borrow(), [5, 6, 7], "each once");
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn received_frames_from_before_the_change_are_dropped_once() {
    run(async {
        for is_stamped in [true, false] {
            received_frames_are_dropped_once::<2>(is_stamped).await;
            received_frames_are_dropped_once::<3>(is_stamped).await;
        }
    })
    .await;
}

/// How many of two copies are passed on, the second one `later` after the first, in a node that receives all the time.
async fn copies_passed(change: Option<CopyWindow>, later: std::time::Duration) -> usize {
    let setting = &Setting::<2>::new(true);
    let can = &setting.can();
    let passed = Rc::new(RefCell::new(0));
    let count = passed.clone();
    setting
        .receiving(can, |got| async move {
            let mut link = link();
            let id = next_id(&mut link);
            say(&setting.others[0], id, 1).await;
            setting.buses[0].sleep(ms(1)).await;
            if let Some(window) = change {
                can.set_window(window);
            }
            got.borrow_mut().clear();
            let id = next_id(&mut link);
            say(&setting.others[0], id, 2).await;
            setting.buses[0].sleep(later).await;
            say(&setting.others[1], id, 2).await;
            setting.buses[0].sleep(ms(1)).await;
            *count.borrow_mut() = got.borrow().len();
        })
        .await;
    passed.take()
}

#[tokio::test(start_paused = true)]
async fn the_receiving_half_goes_by_the_new_window() {
    run(async {
        // the receiver's window is 4.2 ms at 1 Mbit/s and 33 ms at 125 kbit/s
        assert_eq!(copies_passed(None, ms(3)).await, 1);
        assert_eq!(copies_passed(None, ms(20)).await, 2);
        let slow = Some(CopyWindow::classic(K125));
        assert_eq!(copies_passed(slow, ms(20)).await, 1);
        assert_eq!(copies_passed(slow, ms(40)).await, 2);
    })
    .await;
}

/// When a stuck bus loses its frame, with the change to the window for 125 kbit/s or without.
async fn taken_back_after(is_changed: bool) -> std::time::Duration {
    let setting = &Setting::<2>::new(true);
    let can = &setting.can();
    if is_changed {
        can.set_window(CopyWindow::classic(K125));
    }
    let after = Rc::new(RefCell::new(None));
    let seen = after.clone();
    setting
        .receiving(can, |_| async {
            let (mut tx, _) = can.split::<_, 63, 8>(setting.drivers());
            setting.nodes[1].set_connected(false);
            let start = setting.buses[0].now();
            tx.send(next_id(&mut link()), &[1], None).await.unwrap();
            while setting.nodes[1].waiting() != 0 {
                setting.buses[0].sleep(us(100)).await;
            }
            *seen.borrow_mut() = Some(setting.buses[0].now() - start);
        })
        .await;
    after.take().expect("the test ran")
}

#[tokio::test(start_paused = true)]
async fn the_sending_half_goes_by_the_new_window() {
    run(async {
        let [fast, slow] = [taken_back_after(false).await, taken_back_after(true).await];
        assert!((ms(2)..ms(4)).contains(&fast), "{fast:?}");
        assert!((ms(16)..ms(26)).contains(&slow), "{slow:?}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn waiting_frames_are_taken_back_at_the_change() {
    run(async {
        let setting = &Setting::<3>::new(true);
        let can = &setting.can();
        let (mut tx, _) = can.split::<_, 63, 8>(setting.drivers());
        for node in &setting.nodes {
            node.set_connected(false);
        }
        tx.send(next_id(&mut link()), &[1], None).await.unwrap();
        assert!(setting.nodes.iter().all(|node| node.waiting() == 1));
        can.set_window(CopyWindow::classic(K125));
        assert!(setting.nodes.iter().all(|node| node.waiting() == 0));
    })
    .await;
}

/// Without own bytes a mark goes nowhere, also when every driver stamps.
#[tokio::test(start_paused = true)]
async fn marks_are_dropped_without_own_bytes() {
    run(async {
        let setting = &Setting::<2>::new(true);
        assert!(setting.drivers().iter().all(CanTx::stamps_tx));
        let can = &setting.can();
        let (mut tx, _) = can.split::<_, 63, 8>(setting.drivers());
        assert!(!tx.stamps_tx());
        tx.send(next_id(&mut link()), &[1], Some(5)).await.unwrap();
        setting.buses[0].sleep(ms(1)).await;
        assert_eq!(tx.take_tx_stamp(), None);
        assert!(
            setting
                .drivers()
                .iter_mut()
                .all(|driver| driver.take_tx_stamp().is_none())
        );
    })
    .await;
}

/// Each bus gets its number in a marked frame. Received copies may differ or not.
struct Numbered {
    may_differ: bool,
}

impl<const BUSES: usize> OwnBytes<BUSES> for Numbered {
    const USED: bool = true;

    fn fill(&self, bus: usize, mark: u8, data: &mut [u8]) {
        data[1] = mark + bus as u8;
    }

    fn started(&self, _bus: usize, _stamp: TxStamp) {}

    fn received(&self, _bus: usize, _frame: &CanRxFrame, _data: &[u8]) -> bool {
        self.may_differ
    }
}

/// How often a frame is passed on by a majority when its copies are numbered.
async fn numbered_copies_passed(may_differ: bool) -> usize {
    let [from, to] = [Setting::<3>::new(true), Setting::<3>::new(true)];
    let to = Setting {
        nodes: from.others.clone(),
        ..to
    };
    let sender = from.can().with_own_bytes(Numbered { may_differ });
    let (mut tx, _) = sender.split::<_, 63, 8>(from.drivers());
    let receiver = to.can().with_own_bytes(Numbered { may_differ });
    let (_, mut rx) = receiver.split_voting::<Majority<Stop>, _, 63, 8>(to.drivers());
    let mut passed = 0;
    let receive = async {
        let mut buf = [0; 8];
        loop {
            rx.receive(&mut buf).await.expect("the driver doesn't fail");
            passed += 1;
        }
    };
    let send = async {
        tx.send(next_id(&mut link()), &[1, 0], Some(5))
            .await
            .unwrap();
        from.buses[0].sleep(ms(5)).await;
    };
    select(receive, send).await;
    passed
}

#[tokio::test(start_paused = true)]
async fn no_vote_is_taken_on_copies_that_differ_by_design() {
    run(async {
        assert_eq!(numbered_copies_passed(true).await, 1);
        assert_eq!(numbered_copies_passed(false).await, 0);
    })
    .await;
}
