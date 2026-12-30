//! Calls that wait for the firmware's loop, and their replies on the way back.

use core::cell::Cell;
use core::future::poll_fn;
use core::task::{Context, Poll, Waker};

use critical_section::{CriticalSection, Mutex};
use shrink_wrap::BufWriter;
use wire_weaver::{CallContext, ConnectionId, Priority, Route};
use ww_device::mount::flat::{Refusal, late_reply};

use crate::registry::{Kind, Table};

/// Bytes of the arguments of a call that waits for the loop, and of its return value; a text counts four more than
/// its characters. A method with more is a mistake of the registration
/// ([CallTooLong](crate::SetupErrorKind::CallTooLong)).
pub const CALL_LEN_MAX: usize = 64;

/// Bytes of the longest reply: the return value, or an error with a short text, in its event.
pub(crate) const REPLY_LEN_MAX: usize = CALL_LEN_MAX + 32;

/// What a place keeps beside its bytes.
#[derive(Clone, Copy)]
struct Head {
    seq: u32,
    connection: u32,
    item: u32,
    len: usize,
    priority: u8,
}

/// Room for one call: its arguments, then its reply.
pub struct CallPlace(Mutex<PlaceCells>);

struct PlaceCells {
    head: Cell<Head>,
    bytes: [Cell<u8>; REPLY_LEN_MAX],
}

impl CallPlace {
    /// Without a call. All zeros, so that a `static` one takes no flash.
    const fn new() -> Self {
        CallPlace(Mutex::new(PlaceCells {
            head: Cell::new(Head {
                seq: 0,
                connection: 0,
                item: 0,
                len: 0,
                priority: 0,
            }),
            bytes: [const { Cell::new(0) }; REPLY_LEN_MAX],
        }))
    }
}

impl PlaceCells {
    fn set(&self, head: Head, bytes: &[u8]) {
        self.head.set(Head {
            len: bytes.len().min(REPLY_LEN_MAX),
            ..head
        });
        for (cell, byte) in self.bytes.iter().zip(bytes) {
            cell.set(*byte);
        }
    }

    /// Copy the bytes into `buf`.
    fn get(&self, buf: &mut [u8; REPLY_LEN_MAX]) -> Head {
        let head = self.head.get();
        for (byte, cell) in buf.iter_mut().zip(&self.bytes).take(head.len) {
            *byte = cell.get();
        }
        head
    }

    fn copy_from(&self, other: &PlaceCells) {
        self.head.set(other.head.get());
        for (to, from) in self.bytes.iter().zip(&other.bytes) {
            to.set(from.get());
        }
    }
}

/// How far the calls are. In the order they came: `finished` ones whose reply waits to be sent, one that runs, then
/// those that wait.
#[derive(Clone, Copy)]
struct Ring {
    first: usize,
    finished: usize,
    used: usize,
    is_running: bool,
}

/// The calls of a [Registry](crate::Registry) that wait for the firmware's loop: part of a
/// [Storage](crate::Storage), or in memory of one's own for [Registry::in_parts](crate::Registry::in_parts).
pub struct CallQueue<P: ?Sized = [CallPlace]> {
    ring: Mutex<Cell<Ring>>,
    /// The task that waits for a call, and the one that waits for a reply.
    on_call: Mutex<Cell<Option<Waker>>>,
    on_reply: Mutex<Cell<Option<Waker>>>,
    places: P,
}

impl<const CALLS: usize> CallQueue<[CallPlace; CALLS]> {
    /// An empty queue with room for `CALLS` calls.
    pub const fn new() -> Self {
        const {
            assert!(CALLS > 0, "room for one call at least");
        };
        CallQueue {
            ring: Mutex::new(Cell::new(Ring {
                first: 0,
                finished: 0,
                used: 0,
                is_running: false,
            })),
            on_call: Mutex::new(Cell::new(None)),
            on_reply: Mutex::new(Cell::new(None)),
            places: [const { CallPlace::new() }; CALLS],
        }
    }
}

impl<const CALLS: usize> Default for CallQueue<[CallPlace; CALLS]> {
    fn default() -> Self {
        Self::new()
    }
}

/// What there is to run.
enum Next {
    Call(Head),
    Nothing,
    /// Another context runs a call, or this is inside of one.
    Running,
}

impl CallQueue {
    /// The place of the call number `at`, counted from the oldest.
    fn place<'cs>(&'cs self, cs: CriticalSection<'cs>, at: usize) -> Option<&'cs PlaceCells> {
        let index = self.ring.borrow(cs).get().first + at;
        // both are below the length, so one subtraction does for a division
        let index = index.checked_sub(self.places.len()).unwrap_or(index);
        self.places.get(index).map(|place| place.0.borrow(cs))
    }

    /// Let the call wait for the loop.
    pub(crate) fn push(
        &self,
        origin: &CallContext,
        seq: u32,
        item: u32,
        args: &[u8],
    ) -> Result<(), Refusal> {
        if args.len() > CALL_LEN_MAX {
            // longer than the arguments of any method here
            return Err(Refusal::Undecodable);
        }
        let head = Head {
            seq,
            connection: origin.connection.0,
            item,
            len: args.len(),
            priority: origin.priority.level(),
        };
        critical_section::with(|cs| {
            let ring = self.ring.borrow(cs);
            let mut now = ring.get();
            if now.used == self.places.len() {
                return Err(Refusal::Overloaded);
            }
            if let Some(place) = self.place(cs, now.used) {
                place.set(head, args);
                now.used += 1;
                ring.set(now);
            }
            Ok(())
        })?;
        wake(&self.on_call);
        Ok(())
    }

    /// Take the oldest call that waits, its arguments copied into `args`.
    fn start(&self, args: &mut [u8; REPLY_LEN_MAX]) -> Next {
        critical_section::with(|cs| {
            let ring = self.ring.borrow(cs);
            let mut now = ring.get();
            if now.is_running {
                return Next::Running;
            }
            if now.finished == now.used {
                return Next::Nothing;
            }
            let Some(place) = self.place(cs, now.finished) else {
                return Next::Nothing;
            };
            now.is_running = true;
            ring.set(now);
            Next::Call(place.get(args))
        })
    }

    /// Put the reply in the place of the call that ran.
    fn finish(&self, head: Head, reply: &[u8]) {
        critical_section::with(|cs| {
            let ring = self.ring.borrow(cs);
            let mut now = ring.get();
            if let Some(place) = self.place(cs, now.finished) {
                place.set(head, reply);
            }
            now.finished += 1;
            now.is_running = false;
            ring.set(now);
        });
        wake(&self.on_reply);
    }

    /// The oldest reply, copied into `buf`: its route and its length, 0 for a caller that wants none. It stays until
    /// [remove_reply](Self::remove_reply).
    pub(crate) fn reply(&self, buf: &mut [u8; REPLY_LEN_MAX]) -> Option<(Route, usize)> {
        critical_section::with(|cs| {
            if self.ring.borrow(cs).get().finished == 0 {
                return None;
            }
            let head = self.place(cs, 0)?.get(buf);
            let priority = Priority::saturating(head.priority);
            let route = Route::reply(priority, ConnectionId(head.connection));
            Some((route, head.len))
        })
    }

    /// Free the place of the oldest reply.
    pub(crate) fn remove_reply(&self) {
        critical_section::with(|cs| {
            let ring = self.ring.borrow(cs);
            let mut now = ring.get();
            now.first += 1;
            if now.first == self.places.len() {
                now.first = 0;
            }
            now.finished -= 1;
            now.used -= 1;
            ring.set(now);
        });
    }

    /// Forget the calls that didn't start and whose caller waits on a connection that is gone.
    pub(crate) fn forget_gone(&self, is_here: impl Fn(ConnectionId) -> bool) {
        critical_section::with(|cs| {
            let ring = self.ring.borrow(cs);
            let mut now = ring.get();
            let started = now.finished + usize::from(now.is_running);
            let mut kept = started;
            for at in started..now.used {
                let (Some(from), Some(to)) = (self.place(cs, at), self.place(cs, kept)) else {
                    return;
                };
                let head = from.head.get();
                if head.seq == 0 || is_here(ConnectionId(head.connection)) {
                    if at != kept {
                        to.copy_from(from);
                    }
                    kept += 1;
                }
            }
            now.used = kept;
            ring.set(now);
        });
    }

    /// Whether a call waits and none runs.
    fn is_waiting(&self) -> bool {
        let now = critical_section::with(|cs| self.ring.borrow(cs).get());
        !now.is_running && now.finished < now.used
    }

    fn has_reply(&self) -> bool {
        critical_section::with(|cs| self.ring.borrow(cs).get().finished > 0)
    }
}

fn wake(waker: &Mutex<Cell<Option<Waker>>>) {
    if let Some(waker) = critical_section::with(|cs| waker.borrow(cs).take()) {
        waker.wake();
    }
}

/// Ready once `is_ready`; `waker` is woken when that may have changed.
fn ready(
    waker: &Mutex<Cell<Option<Waker>>>,
    cx: &Context<'_>,
    is_ready: impl Fn() -> bool,
) -> Poll<()> {
    let mine = cx.waker().clone();
    critical_section::with(|cs| waker.borrow(cs).set(Some(mine)));
    match is_ready() {
        true => Poll::Ready(()),
        false => Poll::Pending,
    }
}

/// Runs the methods clients called, in the firmware's loop: from [Frozen::runner](crate::Frozen::runner).
///
/// ```no_run
/// # fn work(runner: ww_registry::Runner) {
/// loop {
///     runner.run();
///     // the loop's own work
/// }
/// # }
/// ```
#[derive(Clone, Copy)]
pub struct Runner {
    entries: &'static Table,
    queue: &'static CallQueue,
}

impl Runner {
    pub(crate) fn new(entries: &'static Table, queue: &'static CallQueue) -> Self {
        Runner { entries, queue }
    }

    /// Run the calls that wait, in the order they came; at most as many as the queue holds, so the loop goes on under
    /// load. The next poll of the server sends their replies.
    ///
    /// `false` when it did nothing, as another `run` is at work: a method that calls this doesn't start a second one.
    pub fn run(&self) -> bool {
        for _ in 0..self.queue.places.len() {
            let mut args = [0; REPLY_LEN_MAX];
            let head = match self.queue.start(&mut args) {
                Next::Call(head) => head,
                Next::Nothing => return true,
                Next::Running => return false,
            };
            let args = args.get(..head.len).unwrap_or_default();
            let mut reply = [0; REPLY_LEN_MAX];
            let reply = late_reply(&mut reply, head.seq, |output| {
                self.call(head.item, args, output)
            });
            // an error always fits, so the caller gets an answer
            self.queue.finish(head, reply.unwrap_or_default());
        }
        true
    }

    fn call(&self, item: u32, args: &[u8], output: &mut BufWriter<'_>) -> Result<(), Refusal> {
        let entry = usize::try_from(item)
            .ok()
            .and_then(|at| self.entries.get(at)?.entry());
        match entry.map(|entry| entry.kind) {
            Some(Kind::Method { callee, .. }) => callee.call(args, output),
            _ => Err(Refusal::Unimplemented),
        }
    }

    /// Wait until a client called a method: for an async firmware, in the one task that then calls [run](Self::run).
    pub async fn called(&self) {
        poll_fn(|cx| ready(&self.queue.on_call, cx, || self.queue.is_waiting())).await;
    }

    /// Wait until a reply is there to be sent: for the one task of an async server, which then calls
    /// [send_replies_async](crate::Frozen::send_replies_async).
    pub async fn replied(&self) {
        poll_fn(|cx| ready(&self.queue.on_reply, cx, || self.queue.has_reply())).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(queue: &CallQueue, seq: u32, connection: u32) -> Result<(), Refusal> {
        let origin = CallContext::new(seq).with_connection(ConnectionId(connection));
        queue.push(&origin, seq, 0, &seq.to_le_bytes())
    }

    /// Run the oldest call and give its seq, which its arguments repeat.
    fn run(queue: &CallQueue) -> Option<u32> {
        let mut args = [0; REPLY_LEN_MAX];
        let Next::Call(head) = queue.start(&mut args) else {
            return None;
        };
        assert_eq!(args[..head.len], head.seq.to_le_bytes(), "its own");
        queue.finish(head, &args[..head.len]);
        Some(head.seq)
    }

    fn reply(queue: &CallQueue) -> Option<u32> {
        let mut buf = [0; REPLY_LEN_MAX];
        let (_, len) = queue.reply(&mut buf)?;
        queue.remove_reply();
        Some(u32::from_le_bytes(buf[..len].try_into().expect("a seq")))
    }

    /// Calls and replies keep their order while the ring goes round, and a reply not sent yet takes a place.
    #[test]
    fn calls_keep_their_order() {
        let queue: &CallQueue = &CallQueue::<[CallPlace; 3]>::new();
        assert_eq!((run(queue), reply(queue)), (None, None));
        for round in 0..5 {
            let seqs = [round * 3 + 1, round * 3 + 2, round * 3 + 3];
            for seq in seqs {
                call(queue, seq, 1).expect("room");
            }
            assert_eq!(run(queue), Some(seqs[0]));
            assert_eq!(call(queue, 99, 1), Err(Refusal::Overloaded));
            assert_eq!(reply(queue), Some(seqs[0]));
            assert_eq!(run(queue), Some(seqs[1]));
            assert_eq!(run(queue), Some(seqs[2]));
            assert_eq!(reply(queue), Some(seqs[1]));
            assert_eq!(reply(queue), Some(seqs[2]));
            // moves the start of the ring by one more
            call(queue, 50, 1).expect("room");
            assert_eq!((run(queue), reply(queue)), (Some(50), Some(50)));
        }
    }

    /// Only calls that wait, and only those of a caller that wants a reply, are forgotten with their connection.
    #[test]
    fn the_calls_of_a_gone_client_are_forgotten() {
        let queue: &CallQueue = &CallQueue::<[CallPlace; 5]>::new();
        for (seq, connection) in [(1, 1), (2, 1), (3, 1), (0, 1), (4, 2)] {
            call(queue, seq, connection).expect("room");
        }
        assert_eq!(run(queue), Some(1));
        let mut args = [0; REPLY_LEN_MAX];
        let Next::Call(running) = queue.start(&mut args) else {
            panic!("the second one");
        };
        assert!(matches!(queue.start(&mut args), Next::Running));
        queue.forget_gone(|connection| connection == ConnectionId(2));
        queue.finish(running, &args[..running.len]);
        assert_eq!(
            (run(queue), run(queue), run(queue)),
            (Some(0), Some(4), None)
        );
    }

    /// Arguments longer than any method's are refused, not cut.
    #[test]
    fn long_arguments_are_refused() {
        let queue: &CallQueue = &CallQueue::<[CallPlace; 1]>::new();
        let origin = CallContext::new(1);
        let long = [0; CALL_LEN_MAX + 1];
        assert_eq!(queue.push(&origin, 1, 0, &long), Err(Refusal::Undecodable));
        assert_eq!(queue.push(&origin, 1, 0, &long[1..]), Ok(()));
    }
}
