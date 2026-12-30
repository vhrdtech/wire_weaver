//! How often the drivers of the buses are polled, with one that tells whether it has a frame ([CanRx::has_frame]).

use std::future::poll_fn;

use super::*;

/// When an interrupt brings a frame.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum After {
    /// Right after a short look at the queue, which registers no waker
    Look,
    /// Right after a poll of the driver, which registers it
    Poll,
}

#[derive(Default)]
struct State {
    frames: VecDeque<Frame>,
    waker: Option<Waker>,
    /// How often a frame woke the task
    wakes: usize,
    /// How often the driver did its upkeep, which takes long
    upkeeps: usize,
    /// Polls that gave no frame
    empty_polls: usize,
    arriving: Option<(After, Frame)>,
    /// The bus is off until the upkeep was done this many times
    off_for: usize,
}

impl State {
    fn bring(&mut self, frame: Frame) {
        self.frames.push_back(frame);
        if let Some(waker) = self.waker.take() {
            self.wakes += 1;
            waker.wake();
        }
    }

    fn interrupt(&mut self, now: After) {
        if let Some((_, frame)) = self.arriving.take_if(|(when, _)| *when == now) {
            self.bring(frame);
        }
    }

    fn tend(&mut self, cx: &Context<'_>) {
        self.waker = Some(cx.waker().clone());
        self.upkeeps += 1;
        self.off_for = self.off_for.saturating_sub(1);
    }
}

/// The driver of a bus. The test has a clone of it.
#[derive(Clone, Default)]
struct Bus(Rc<RefCell<State>>);

impl Bus {
    /// Upkeeps and empty polls since the last call.
    fn take_counts(&self) -> (usize, usize) {
        let mut state = self.0.borrow_mut();
        let state = &mut *state;
        (
            std::mem::take(&mut state.upkeeps),
            std::mem::take(&mut state.empty_polls),
        )
    }
}

impl CanRx for Bus {
    type Error = Infallible;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Infallible> {
        poll_fn(|cx| {
            let mut state = self.0.borrow_mut();
            state.tend(cx);
            let Some(frame) = state.frames.pop_front() else {
                state.empty_polls += 1;
                state.interrupt(After::Poll);
                return Poll::Pending;
            };
            buf[0] = frame.byte;
            Poll::Ready(Ok(CanRxFrame {
                id: frame.id,
                extended: true,
                len: 1,
                stamp: Some(Instant::from_micros(frame.at)),
            }))
        })
        .await
    }

    fn next_priority(&mut self) -> Option<Priority> {
        let state = self.0.borrow();
        let next = state.frames.front()?;
        Some(Priority::saturating(7 - (next.id >> 26) as u8))
    }

    fn has_frame(&mut self, upkeep: Option<&mut Context<'_>>) -> Option<bool> {
        let mut state = self.0.borrow_mut();
        let is_short = upkeep.is_none();
        if let Some(cx) = upkeep {
            state.tend(cx);
        }
        let has_frame = !state.frames.is_empty();
        if is_short {
            state.interrupt(After::Look);
        }
        Some(has_frame)
    }

    fn take_rx_overflows(&mut self) -> u32 {
        0
    }
}

/// One poll of `receive`: the byte of the frame that it passes on.
fn poll_once(rx: &mut impl CanRx<Error: std::fmt::Debug>) -> Option<u8> {
    let mut buf = [0; 8];
    let mut cx = Context::from_waker(Waker::noop());
    let read = pin!(rx.receive(&mut buf)).poll(&mut cx);
    match read {
        Poll::Ready(read) => {
            read.expect("no driver fails");
            Some(buf[0])
        }
        Poll::Pending => None,
    }
}

/// A server passes a frame on with one poll and waits with the next one: each does the upkeep of each bus once, and only the
/// one that waits polls an empty bus.
#[test]
fn an_empty_bus_is_polled_once_when_the_task_waits() {
    let buses = [Bus::default(), Bus::default()];
    let can = can::<2>();
    let (_tx, mut rx) = can.split::<_, 63, 8>(buses.clone());
    assert_eq!(poll_once(&mut rx), None);
    assert_eq!(buses.each_ref().map(Bus::take_counts), [(1, 1); 2]);
    for frame in frames(&mut link(), 40) {
        for bus in &buses {
            bus.0.borrow_mut().bring(frame);
        }
        assert_eq!(poll_once(&mut rx), Some(frame.byte));
        assert_eq!(buses.each_ref().map(Bus::take_counts), [(1, 0); 2]);
        // the copy of the other bus is dropped
        assert_eq!(poll_once(&mut rx), None);
        assert_eq!(buses.each_ref().map(Bus::take_counts), [(1, 1); 2]);
    }
}

/// The frame comes between the look at a queue and the wait, or after the driver was polled for the wait.
#[test]
fn a_frame_that_comes_before_the_wait_is_not_missed() {
    let frame = frames(&mut link(), 1)[0];
    for bus in 0..2 {
        for when in [After::Look, After::Poll] {
            let buses = [Bus::default(), Bus::default()];
            buses[bus].0.borrow_mut().arriving = Some((when, frame));
            let can = can::<2>();
            let (_tx, mut rx) = can.split::<_, 63, 8>(buses.clone());
            let mut buf = [0; 8];
            let mut read = pin!(rx.receive(&mut buf));
            let mut cx = Context::from_waker(Waker::noop());
            let mut polled = read.as_mut().poll(&mut cx);
            if when == After::Poll {
                assert!(polled.is_pending(), "bus {bus}");
                assert_eq!(buses[bus].0.borrow().wakes, 1, "bus {bus}");
                polled = read.as_mut().poll(&mut cx);
            }
            assert!(polled.is_ready(), "bus {bus}, after a {when:?}");
        }
    }
}

/// Bus 1 left with a frame that still waits here, and only the upkeep brings it back. Bus 0 has a frame for every poll, so
/// the task never waits.
#[test]
fn a_bus_comes_back_while_another_one_never_pauses() {
    const OFF_FOR: usize = 5;
    let all = frames(&mut link(), 40);
    let buses = [Bus::default(), Bus::default()];
    buses[0].0.borrow_mut().frames.extend(&all);
    {
        let mut off = buses[1].0.borrow_mut();
        off.frames.push_back(all[0]);
        off.off_for = OFF_FOR;
    }
    let can = can::<2>();
    let (_tx, mut rx) = can.split::<_, 63, 8>(buses.clone());
    for (call, frame) in all.iter().enumerate() {
        assert_eq!(poll_once(&mut rx), Some(frame.byte));
        for bus in &buses {
            let (upkeeps, empty_polls) = bus.take_counts();
            assert_eq!((upkeeps, empty_polls), (1, 0), "call {call}");
        }
        let is_off = buses[1].0.borrow().off_for > 0;
        assert_eq!(is_off, call + 1 < OFF_FOR, "call {call}");
    }
}
