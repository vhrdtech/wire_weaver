//! What a step of a schedule leaves to move goes bus by bus.

use std::cell::RefCell;
use std::convert::Infallible;
use std::future::pending;
use std::rc::Rc;
use std::task::Waker;

use wire_weaver::lifecycle::Instant;
use ww_device::Clock;
use ww_device::can::hold::{Arming, CanHold, SlotCounts, TxFrame};
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::RedundantCan;
use ww_device::can::{CanQueue, CanQueueState, CanTx};

use crate::station::WINDOW;

struct Stopped;

impl Clock for Stopped {
    fn now(&self) -> Instant {
        Instant::from_micros(1000)
    }

    async fn wait_until(&self, _at: Instant) {
        pending().await
    }
}

/// Which bus was asked to move a frame, and what it said.
type Asked = Rc<RefCell<Vec<(usize, bool)>>>;

/// The buses whose slot was armed, each with the looks at the controllers before that.
type Armed = Rc<RefCell<Vec<(usize, usize)>>>;

/// Has `left` frames to move, and sends nothing.
struct Moves {
    bus: usize,
    left: u32,
    asked: Asked,
    armed: Armed,
}

impl CanHold for Moves {
    fn go_on(&mut self) -> bool {
        let is_moved = self.left > 0;
        self.left = self.left.saturating_sub(1);
        self.asked.borrow_mut().push((self.bus, is_moved));
        is_moved
    }

    fn arm_slot(&mut self, _at: Instant) -> Arming {
        let looks = self.asked.borrow().len();
        self.armed.borrow_mut().push((self.bus, looks));
        // the second bus can't
        if self.bus == 0 {
            Arming::Armed
        } else {
            Arming::Later
        }
    }

    fn hold(&mut self) {}

    fn drop_held(&mut self, _is: impl FnMut(TxFrame<'_>) -> bool) -> bool {
        false
    }

    fn send_slot(&mut self, _frame: TxFrame<'_>) {}

    fn close(&mut self) {}

    fn release(&mut self) {}

    fn is_held(&mut self) -> bool {
        false
    }

    fn slots(&mut self, _bus: usize) -> SlotCounts {
        SlotCounts::default()
    }
}

impl CanTx for Moves {
    type Error = Infallible;

    async fn send(&mut self, _id: u32, _data: &[u8], _mark: Option<u8>) -> Result<(), Infallible> {
        Ok(())
    }
}

impl CanQueue for Moves {
    fn try_send(&mut self, _: u32, _: &[u8], _: Option<u8>) -> Result<bool, Infallible> {
        Ok(true)
    }

    fn state(&mut self) -> CanQueueState {
        CanQueueState {
            waiting: 0,
            on_bus: true,
            is_error_passive: None,
            times_off: 0,
            unsent_at_off: None,
        }
    }

    fn cancel_waiting(&mut self) {}

    fn wake_on_change(&mut self, _waker: &Waker) {}
}

fn buses(asked: &Asked, armed: &Armed) -> [Moves; 2] {
    std::array::from_fn(|bus| Moves {
        bus,
        left: 2,
        asked: asked.clone(),
        armed: armed.clone(),
    })
}

/// Each look at a controller takes time that the preparation of a slot needs.
const EACH_BUS_ONCE: [(usize, bool); 6] = [
    (0, true),
    (0, true),
    (0, false),
    (1, true),
    (1, true),
    (1, false),
];

#[test]
fn a_bus_of_a_redundant_node_that_is_done_is_not_asked_again() {
    let asked = Asked::default();
    let can = RedundantCan::<NoopRawMutex, _, _, 2>::new(
        buses(&asked, &Armed::default()),
        Stopped,
        WINDOW,
    );
    let can = can.with_slots();
    (&can).go_on_all();
    assert_eq!(*asked.borrow(), EACH_BUS_ONCE);
}

#[test]
fn a_controller_of_several_that_is_done_is_not_asked_again() {
    let asked = Asked::default();
    buses(&asked, &Armed::default()).go_on_all();
    assert_eq!(*asked.borrow(), EACH_BUS_ONCE);
}

/// The frames of the second bus take as long as those of the first one, whose slot may come before they are moved.
const ARMED_IN_TURN: [(usize, usize); 2] = [(0, 3), (1, 6)];

#[test]
fn a_bus_of_a_redundant_node_is_armed_before_the_next_one_moves_frames() {
    let (asked, armed) = (Asked::default(), Armed::default());
    let buses = buses(&asked, &armed);
    let can = RedundantCan::<NoopRawMutex, _, _, 2>::new(buses, Stopped, WINDOW);
    let can = can.with_slots();
    let arming = (&can).go_on_and_arm(Instant::from_micros(2000));
    assert_eq!(arming, Arming::Later, "as one of them can't");
    assert_eq!(*asked.borrow(), EACH_BUS_ONCE);
    assert_eq!(*armed.borrow(), ARMED_IN_TURN);
}

#[test]
fn a_controller_of_several_is_armed_before_the_next_one_moves_frames() {
    let (asked, armed) = (Asked::default(), Armed::default());
    let arming = buses(&asked, &armed).go_on_and_arm(Instant::from_micros(2000));
    assert_eq!(arming, Arming::Later, "as one of them can't");
    assert_eq!(*asked.borrow(), EACH_BUS_ONCE);
    assert_eq!(*armed.borrow(), ARMED_IN_TURN);
}
