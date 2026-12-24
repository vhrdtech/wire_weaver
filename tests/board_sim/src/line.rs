//! A line between two boards that a test can cut, hold up or lose messages on. Writes wait once before they go on, as
//! a DMA transfer does.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::poll_fn;
use std::rc::Rc;
use std::task::{Poll, Waker};

use wire_weaver::Priority;
use ww_device::{MessageRx, MessageTx};

type Message = (u8, Vec<u8>);

/// What travels one way.
#[derive(Default)]
struct Way {
    messages: RefCell<VecDeque<Message>>,
    reader: RefCell<Option<Waker>>,
    /// Drops what is sent.
    loses: Cell<bool>,
    /// Keeps what is sent until it is let go.
    holds: Cell<bool>,
    held: RefCell<Vec<Message>>,
}

impl Way {
    fn deliver(&self, messages: impl IntoIterator<Item = Message>) {
        if self.loses.get() {
            messages.into_iter().for_each(drop);
        } else if self.holds.get() {
            self.held.borrow_mut().extend(messages);
        } else {
            self.messages.borrow_mut().extend(messages);
            self.wake();
        }
    }

    fn wake(&self) {
        if let Some(waker) = self.reader.borrow_mut().take() {
            waker.wake();
        }
    }
}

/// The line, for the test.
#[derive(Clone, Default)]
pub struct Line {
    to_board: Rc<Way>,
    to_caller: Rc<Way>,
    is_cut: Rc<Cell<bool>>,
}

impl Line {
    /// The caller's end and the board's.
    pub fn ends(&self) -> [End; 2] {
        [
            (&self.to_board, &self.to_caller),
            (&self.to_caller, &self.to_board),
        ]
        .map(|(out, inbox)| End {
            out: out.clone(),
            inbox: inbox.clone(),
            is_cut: self.is_cut.clone(),
        })
    }

    /// Cuts the line, or connects it again.
    pub fn set_cut(&self, is_cut: bool) {
        self.is_cut.set(is_cut);
        for way in [&self.to_board, &self.to_caller] {
            way.messages.borrow_mut().clear();
            way.wake();
        }
    }

    /// Loses every message to the board.
    pub fn set_lost(&self, is_lost: bool) {
        self.to_board.loses.set(is_lost);
    }

    /// Holds up what the board sends.
    pub fn hold(&self) {
        self.to_caller.holds.set(true);
    }

    /// Delivers what was held up, and goes on.
    pub fn let_go(&self) {
        self.to_caller.holds.set(false);
        let held = std::mem::take(&mut *self.to_caller.held.borrow_mut());
        self.to_caller.deliver(held);
    }
}

/// One end of a [Line].
#[derive(Clone)]
pub struct End {
    out: Rc<Way>,
    inbox: Rc<Way>,
    is_cut: Rc<Cell<bool>>,
}

impl End {
    /// What a loop sends and receives with.
    pub fn halves(self) -> (Tx, Rx) {
        let tx = Tx {
            end: self.clone(),
            unflushed: vec![],
        };
        let rx = Rx {
            end: self,
            current: None,
        };
        (tx, rx)
    }

    fn check(&self) -> Result<(), ()> {
        if self.is_cut.get() { Err(()) } else { Ok(()) }
    }
}

/// Waits once.
async fn transfer() {
    let mut is_done = false;
    poll_fn(|cx| {
        if std::mem::replace(&mut is_done, true) {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

/// The sending half of an [End].
pub struct Tx {
    end: End,
    unflushed: Vec<Message>,
}

impl MessageTx for Tx {
    type Error = ();
    type Key = ();
    type PeerState = ();

    async fn write_message(
        &mut self,
        kind: u8,
        _priority: Priority,
        message: &[u8],
    ) -> Result<(), ()> {
        transfer().await;
        self.end.check()?;
        self.unflushed.push((kind, message.to_vec()));
        Ok(())
    }

    async fn flush(&mut self) -> Result<(), ()> {
        transfer().await;
        self.end.check()?;
        self.end.out.deliver(self.unflushed.drain(..));
        Ok(())
    }

    fn reset(&mut self) {
        self.unflushed.clear();
    }

    fn switch_to(&mut self, _to: (), _state: ()) {}
}

/// The receiving half of an [End].
pub struct Rx {
    end: End,
    current: Option<Message>,
}

impl MessageRx for Rx {
    type Error = ();
    type Key = ();

    async fn wait_message(&mut self) -> Result<(), ()> {
        poll_fn(|cx| {
            if self.end.is_cut.get() {
                return Poll::Ready(Err(()));
            }
            if self.current.is_none() {
                self.current = self.end.inbox.messages.borrow_mut().pop_front();
            }
            if self.current.is_some() {
                return Poll::Ready(Ok(()));
            }
            *self.end.inbox.reader.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    fn message(&self) -> Option<((), u8, &[u8])> {
        let (kind, message) = self.current.as_ref()?;
        Some(((), *kind, message))
    }

    fn consume(&mut self) {
        self.current = None;
    }

    async fn wait_connected(&mut self) {
        poll_fn(|cx| {
            if !self.end.is_cut.get() {
                return Poll::Ready(());
            }
            *self.end.inbox.reader.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    fn reset(&mut self) {
        self.current = None;
    }

    fn max_message_len(&self) -> usize {
        512
    }
}
