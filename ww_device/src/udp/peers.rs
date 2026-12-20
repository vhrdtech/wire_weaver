//! The slot table of a host program: which host each connection serves, and who receives from the shared socket.
//!
//! One socket serves up to `PEERS` hosts, one slot each. A slot is served by one [UdpSource] / [UdpSink] pair,
//! either for good ([UdpSource::new]) or for one connection ([UdpPeers::accept], then [UdpSource::new]; the slot
//! is freed when the source is dropped). Firmware serves several hosts with one server instead, see
//! [udp_server](super::udp_server).
//!
//! Routing, for each datagram received:
//! - from a host a slot serves: that slot's;
//! - from another host, starting link setup: the host gets a free slot, or the one heard from least recently. Its
//!   setup datagram waits in that slot until the slot's source adopts it (or [UdpPeers::accept] hands the slot
//!   out), and what the host sends meanwhile comes out after it. A slot served for good is taken over at once, as
//!   if a USB device was opened by another process; a connection is ended instead, and the host's next hello takes
//!   the slot once the connection is dropped;
//! - anything else is dropped.
//!
//! A source that waits receives into its own framer, one datagram at a time; a datagram for another slot is copied
//! into the table's handover buffer, and that slot copies it out. Nobody receives while a datagram waits in the
//! handover buffer: a slow slot holds up the others for as long as its server does not wait, and no datagram is lost
//! to it. A host waiting for [UdpPeers::accept] holds up nobody.
//!
//! The table is behind a mutex, so that connections run on any thread of a multi-threaded runtime. It is only
//! touched between awaits, never while a receive waits.
//!
//! [UdpSource]: super::UdpSource
//! [UdpSink]: super::UdpSink
//! [UdpSource::new]: super::UdpSource::new

use core::future::{pending, poll_fn};
use core::task::{Poll, Waker};

use ww_link::UDP_MAX_DATAGRAM_LEN;

use super::{DatagramSocket, SetupDatagram, UdpError};
use crate::fmt::{debug, warn};
use sealed::State;

/// One socket shared by the connections of up to `PEERS` hosts, see the [module docs](self). Takes a datagram
/// buffer of [UDP_MAX_DATAGRAM_LEN], a setup datagram (27 bytes) and about 60 bytes per slot, in addition to the
/// socket. `Sync`, so that connections run on any thread.
pub struct UdpPeers<S: DatagramSocket, const PEERS: usize> {
    socket: S,
    state: std::sync::Mutex<State<S::Addr, PEERS>>,
}

struct Slot<A> {
    peer: Option<A>,
    setup: Setup<A>,
    claim: Claim,
    heard_at: u32,
    waker: Option<Waker>,
    /// Ended for a new host ([Claim::Accepted] only): the source fails from now on
    evicted: bool,
}

impl<A> Slot<A> {
    const fn new() -> Self {
        Slot {
            peer: None,
            setup: Setup::None,
            claim: Claim::None,
            heard_at: 0,
            waker: None,
            evicted: false,
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Claim {
    /// No source
    None,
    /// A source for good: it adopts every host given to its slot
    Fixed,
    /// An accepted connection: it serves one host
    Accepted,
}

/// The setup datagram a slot holds.
#[derive(Copy, Clone)]
enum Setup<A> {
    None,
    /// Of a host given the slot, waiting for the slot's source to adopt it (or for [UdpPeers::accept])
    Waiting(SetupDatagram<A>),
    /// Of the adopted host, returned by the source's next read
    Replay(SetupDatagram<A>),
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Handover {
    Idle,
    /// Someone receives from the socket
    Receiving,
    /// The handover buffer holds a datagram of `len` bytes for `slot`
    For {
        slot: usize,
        len: usize,
    },
}

/// Where a received datagram goes.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Route {
    Slot(usize),
    /// Its sender was given a slot, the datagram waits there ([Setup::Waiting])
    Takeover,
    Drop,
}

/// What a waiting slot may do next.
enum Turn {
    Evicted,
    Takeover,
    Handover(usize),
    /// Receive from the socket: the receiving role is taken, a [Receiving] gives it back
    Receive,
}

/// The wakers of every slot and of [UdpPeers::accept], taken out of the table to be woken after it is released.
struct Wakers<const PEERS: usize>([Option<Waker>; PEERS], Option<Waker>);

impl<const PEERS: usize> Wakers<PEERS> {
    fn wake(self) {
        for w in self.0.into_iter().flatten() {
            w.wake();
        }
        if let Some(w) = self.1 {
            w.wake();
        }
    }
}

impl<A: Copy + PartialEq, const PEERS: usize> State<A, PEERS> {
    const fn new() -> Self {
        const { assert!(PEERS > 0, "UdpPeers needs at least one slot") };
        State {
            slots: [const { Slot::new() }; PEERS],
            buf: [0u8; UDP_MAX_DATAGRAM_LEN],
            handover: Handover::Idle,
            listening: false,
            accept_waker: None,
            tick: 0,
        }
    }

    fn slot(&mut self, slot: usize) -> &mut Slot<A> {
        match self.slots.get_mut(slot) {
            Some(s) => s,
            // spirit-level: allow(C0005) a slot index past PEERS is a bug in the caller, documented under Panics
            None => panic!("udp: slot out of range"),
        }
    }

    fn take_wakers(&mut self) -> Wakers<PEERS> {
        Wakers(
            core::array::from_fn(|i| self.slots[i].waker.take()),
            self.accept_waker.take(),
        )
    }

    /// A source serves `slot` from now on.
    fn claim(&mut self, slot: usize) {
        let s = self.slot(slot);
        match s.claim {
            Claim::None => s.claim = Claim::Fixed,
            Claim::Accepted => {}
            // spirit-level: allow(C0005) two sources on one slot is a bug in the caller, documented under Panics
            Claim::Fixed => panic!("udp: a slot has one source"),
        }
    }

    /// The source of `slot` is gone: the slot is free, and a host or a datagram waiting for it is dropped.
    fn release(&mut self, slot: usize) {
        let s = self.slot(slot);
        s.peer = None;
        s.setup = Setup::None;
        s.claim = Claim::None;
        s.evicted = false;
        if matches!(self.handover, Handover::For { slot: s, .. } if s == slot) {
            self.handover = Handover::Idle;
        }
    }

    /// `slot` serves the host of `setup` from now on.
    fn adopt(&mut self, slot: usize, setup: SetupDatagram<A>) {
        let tick = self.tick;
        let s = self.slot(slot);
        s.peer = Some(setup.from);
        s.heard_at = tick;
        debug!("udp: peer adopted in slot {}", slot);
    }

    /// The setup datagram of a host waiting for `slot`, taken out.
    fn take_waiting(&mut self, slot: usize) -> Option<SetupDatagram<A>> {
        let s = self.slot(slot);
        let Setup::Waiting(setup) = s.setup else {
            return None;
        };
        s.setup = Setup::None;
        Some(setup)
    }

    /// The setup datagram of the host `slot` adopted, not read yet, taken out.
    fn take_replay(&mut self, slot: usize) -> Option<SetupDatagram<A>> {
        let s = self.slot(slot);
        let Setup::Replay(setup) = s.setup else {
            return None;
        };
        s.setup = Setup::None;
        Some(setup)
    }

    /// Nobody receives, and the handover buffer is free. A host waiting for its slot holds up nobody.
    fn may_receive(&self) -> bool {
        self.handover == Handover::Idle
    }

    /// What `slot` may do next, `None` to wait (its waker is kept).
    fn turn(&mut self, slot: usize, waker: &Waker) -> Option<Turn> {
        if self.slot(slot).evicted {
            return Some(Turn::Evicted);
        }
        if matches!(self.slot(slot).setup, Setup::Waiting(_)) {
            return Some(Turn::Takeover);
        }
        if let Handover::For { slot: to, len } = self.handover
            && to == slot
        {
            return Some(Turn::Handover(len));
        }
        if self.may_receive() {
            self.handover = Handover::Receiving;
            return Some(Turn::Receive);
        }
        self.slot(slot).waker = Some(waker.clone());
        None
    }

    /// Route a datagram the receiver of `me` (None for [UdpPeers::accept]) received: true when it is for `me`,
    /// otherwise it is handed over or kept as a takeover, or dropped. Ends the receiving role.
    fn deliver(&mut self, from: A, datagram: &[u8], me: Option<usize>) -> bool {
        self.handover = Handover::Idle;
        match self.route(from, datagram, me) {
            Route::Slot(slot) if Some(slot) == me => return true,
            Route::Slot(slot) => {
                let len = copy_into(&mut self.buf, datagram);
                self.handover = Handover::For { slot, len };
            }
            Route::Takeover => {}
            // e.g., a host from a previous session that did not notice the takeover yet
            Route::Drop => warn!("udp: dropping datagram from another host"),
        }
        false
    }

    /// Where a datagram from `from` goes; a host that starts link setup waits in the slot it is given. `me` is the
    /// slot of the source that received it, preferred when free.
    fn route(&mut self, from: A, datagram: &[u8], me: Option<usize>) -> Route {
        let tick = self.tick.wrapping_add(1);
        self.tick = tick;
        if let Some(s) = self.slots.iter_mut().position(|s| s.peer == Some(from)) {
            self.slot(s).heard_at = tick;
            return Route::Slot(s);
        }
        let setup = SetupDatagram::new(datagram, from);
        // a host that waits for its slot: a source is there to adopt it, so what follows goes there and comes out
        // after its setup; with none yet, a newer setup replaces the one waiting and anything else is dropped
        if let Some(s) = self
            .slots
            .iter()
            .position(|s| matches!(s.setup, Setup::Waiting(w) if w.from == from))
        {
            if self.slot(s).claim != Claim::None {
                return Route::Slot(s);
            }
            let Some(setup) = setup else {
                return Route::Drop;
            };
            self.slot(s).setup = Setup::Waiting(setup);
            return Route::Takeover;
        }
        let Some(setup) = setup else {
            return Route::Drop;
        };
        // a connection ended for a new host is still going: no other is ended until it is gone
        if self.slots.iter().any(|s| s.evicted) {
            return Route::Drop;
        }
        let slot = match self.free_slot(me) {
            Some(slot) => slot,
            None => {
                let Some(slot) = self.least_recent() else {
                    return Route::Drop;
                };
                let listening = self.listening;
                let s = self.slot(slot);
                if s.claim == Claim::Accepted {
                    // nobody accepts the new host any more: no connection is ended for it
                    if !listening {
                        return Route::Drop;
                    }
                    debug!(
                        "udp: every slot is taken, ending the connection in slot {}",
                        slot
                    );
                    s.evicted = true;
                    s.peer = None;
                    return Route::Drop;
                }
                slot
            }
        };
        debug!("udp: another host started link setup, slot {}", slot);
        self.slot(slot).setup = Setup::Waiting(setup);
        Route::Takeover
    }

    /// A slot without a host that a source serves or that [UdpPeers::accept] can hand out, `me` first.
    /// One where no other host waits first; else a newer host takes a waiting one's place, and that one starts over.
    fn free_slot(&self, me: Option<usize>) -> Option<usize> {
        let free = |i: usize, unasked: bool| {
            self.slots.get(i).is_some_and(|s| {
                s.peer.is_none()
                    && !s.evicted
                    && (!unasked || matches!(s.setup, Setup::None))
                    && match s.claim {
                        Claim::Fixed => true,
                        Claim::None => self.listening,
                        Claim::Accepted => false,
                    }
            })
        };
        for unasked in [true, false] {
            if let Some(me) = me
                && free(me, unasked)
            {
                return Some(me);
            }
            if let Some(i) = (0..PEERS).find(|&i| free(i, unasked)) {
                return Some(i);
            }
        }
        None
    }

    /// The slot with a host heard from least recently.
    fn least_recent(&self) -> Option<usize> {
        let tick = self.tick;
        (0..PEERS)
            .filter(|&i| self.slots[i].peer.is_some())
            .max_by_key(|&i| tick.wrapping_sub(self.slots[i].heard_at))
    }
}

impl<S: DatagramSocket, const PEERS: usize> UdpPeers<S, PEERS> {
    /// # Panics
    ///
    /// At compile time: no slot.
    pub const fn new(socket: S) -> Self {
        UdpPeers {
            socket,
            state: std::sync::Mutex::new(State::new()),
        }
    }

    pub fn socket(&self) -> &S {
        &self.socket
    }

    /// The host `slot` serves, if any.
    ///
    /// # Panics
    ///
    /// `slot` is not below `PEERS`.
    pub fn peer(&self, slot: usize) -> Option<S::Addr> {
        self.with(|t| t.slot(slot).peer)
    }

    /// Run `f` on the table, alone.
    fn with<R>(&self, f: impl FnOnce(&mut State<S::Addr, PEERS>) -> R) -> R {
        // a panic while routing can leave the table half changed: the program restarts the server
        match self.state.lock() {
            Ok(mut state) => f(&mut state),
            // spirit-level: allow(C0005) a poisoned table is not served on, see above
            Err(_) => panic!("udp: a thread panicked while holding the peer table"),
        }
    }

    fn wake_all(&self) {
        self.with(State::take_wakers).wake();
    }

    fn release(&self, slot: usize) {
        self.with(|t| t.release(slot));
        self.wake_all();
    }

    /// Where `slot` sends to.
    fn send_to(&self, slot: usize) -> Result<S::Addr, UdpError<S::SendError>> {
        self.with(|t| {
            let s = t.slot(slot);
            if s.evicted {
                return Err(UdpError::PeerChanged);
            }
            s.peer.ok_or(UdpError::NoPeer)
        })
    }

    /// The next host to serve, and its address: a slot to make a [UdpSource] / [UdpSink] pair for, whose source
    /// adopts the host in its first `wait_connected()`. Make them before calling `accept()` again: until the source
    /// adopts the host, nothing else is received. The slot is free again when that source is dropped, so a connection is served
    /// once. Receives into `buf` while no source does. Cancel-safe.
    ///
    /// When every slot is taken, a new host ends the connection heard from least recently and is served once that
    /// connection is dropped, from its next hello.
    ///
    /// # Errors
    ///
    /// Receiving from the socket failed.
    ///
    /// [UdpSource]: super::UdpSource
    /// [UdpSink]: super::UdpSink
    pub async fn accept(
        &self,
        buf: &mut [u8; UDP_MAX_DATAGRAM_LEN],
    ) -> Result<(usize, S::Addr), S::RecvError> {
        self.with(|t| t.listening = true);
        loop {
            let accepted = poll_fn(|cx| {
                self.with(|t| {
                    let waiting = t.slots.iter().enumerate().find_map(|(i, s)| match s.setup {
                        Setup::Waiting(w) if s.claim == Claim::None => Some((i, w.from)),
                        _ => None,
                    });
                    if let Some((slot, from)) = waiting {
                        t.slot(slot).claim = Claim::Accepted;
                        return Poll::Ready(Some((slot, from)));
                    }
                    if t.may_receive() {
                        t.handover = Handover::Receiving;
                        return Poll::Ready(None);
                    }
                    t.accept_waker = Some(cx.waker().clone());
                    Poll::Pending
                })
            })
            .await;
            if let Some((slot, from)) = accepted {
                debug!("udp: accepted a host in slot {}", slot);
                return Ok((slot, from));
            }
            let receiving = Receiving::new(self);
            let (len, from) = self.socket.recv_from(buf).await?;
            let datagram = buf.get(..len).unwrap_or(buf);
            receiving.deliver(from, datagram, None);
        }
    }

    /// Hand out no more hosts, after the last [accept](Self::accept): with every slot taken, a new host is dropped
    /// instead of ending a connection for it. The connections accepted go on. Calling `accept` again hands out
    /// hosts again.
    pub fn stop_accepting(&self) {
        self.with(|t| t.listening = false);
    }

    /// Wait until `slot` has something, or may receive.
    async fn turn(&self, slot: usize) -> Turn {
        poll_fn(|cx| match self.with(|t| t.turn(slot, cx.waker())) {
            Some(turn) => Poll::Ready(turn),
            None => Poll::Pending,
        })
        .await
    }

    async fn read_shared(
        &self,
        slot: usize,
        buf: &mut [u8],
    ) -> Result<usize, UdpError<S::RecvError>> {
        if let Some(d) = self.with(|t| t.take_replay(slot)) {
            return Ok(copy_into(buf, d.bytes()));
        }
        loop {
            match self.turn(slot).await {
                Turn::Evicted => return Err(UdpError::PeerChanged),
                Turn::Takeover => {
                    // a slot without a host takes its first one at once, one serving a host goes down first
                    let first = self.with(|t| {
                        if t.slot(slot).peer.is_some() {
                            return None;
                        }
                        let setup = t.take_waiting(slot)?;
                        t.adopt(slot, setup);
                        Some(setup)
                    });
                    let Some(setup) = first else {
                        return Err(UdpError::PeerChanged);
                    };
                    self.wake_all();
                    return Ok(copy_into(buf, setup.bytes()));
                }
                Turn::Handover(len) => {
                    let len = self.with(|t| {
                        t.handover = Handover::Idle;
                        copy_into(buf, t.buf.get(..len).unwrap_or(&t.buf))
                    });
                    self.wake_all();
                    return Ok(len);
                }
                Turn::Receive => {
                    let receiving = Receiving::new(self);
                    let (len, from) = self.socket.recv_from(buf).await.map_err(UdpError::Socket)?;
                    let len = len.min(buf.len());
                    let datagram = buf.get(..len).unwrap_or(buf);
                    let mine = receiving.deliver(from, datagram, Some(slot));
                    if mine {
                        return Ok(len);
                    }
                }
            }
        }
    }

    /// Up once `slot` may read: a host given to it is adopted. A slot served for good is up without a host, like a
    /// medium without connections: its reads adopt the first host. A connection whose host was taken from it never
    /// comes up again.
    async fn wait_connected_shared(&self, slot: usize) {
        let up = poll_fn(|cx| {
            self.with(|t| {
                if t.slot(slot).evicted {
                    return Poll::Ready(false);
                }
                if let Some(setup) = t.take_waiting(slot) {
                    t.adopt(slot, setup);
                    t.slot(slot).setup = Setup::Replay(setup);
                    return Poll::Ready(true);
                }
                let s = t.slot(slot);
                if s.claim == Claim::Fixed || s.peer.is_some() {
                    return Poll::Ready(true);
                }
                s.waker = Some(cx.waker().clone());
                Poll::Pending
            })
        })
        .await;
        self.wake_all();
        if !up {
            // a connection serves one host
            pending::<()>().await;
        }
    }
}

/// Holds the receiving role, taken by the [Turn::Receive] just returned: [deliver](Self::deliver) ends it with what
/// was received, dropping it unused (a cancelled receive) ends it with nothing. Either way whoever waits is woken.
///
/// Ended once, by whoever holds it: on a computer another source takes the role the moment it is ended, and must
/// not lose it to this one.
struct Receiving<'p, S: DatagramSocket, const PEERS: usize> {
    peers: &'p UdpPeers<S, PEERS>,
    held: bool,
}

impl<'p, S: DatagramSocket, const PEERS: usize> Receiving<'p, S, PEERS> {
    fn new(peers: &'p UdpPeers<S, PEERS>) -> Self {
        Receiving { peers, held: true }
    }

    /// Route `datagram` from `from` and end the role, see [State::deliver].
    fn deliver(mut self, from: S::Addr, datagram: &[u8], me: Option<usize>) -> bool {
        self.held = false;
        self.peers.with(|t| t.deliver(from, datagram, me))
    }
}

impl<S: DatagramSocket, const PEERS: usize> Drop for Receiving<'_, S, PEERS> {
    fn drop(&mut self) {
        if self.held {
            self.peers.with(|t| {
                debug_assert!(
                    t.handover == Handover::Receiving,
                    "only the holder ends the receiving role"
                );
                t.handover = Handover::Idle;
            });
        }
        self.peers.wake_all();
    }
}

/// Copy `datagram` to the start of `buf`, cut to fit (as a socket truncates); returns the length copied.
fn copy_into(buf: &mut [u8], datagram: &[u8]) -> usize {
    let len = datagram.len().min(buf.len());
    if let (Some(to), Some(from)) = (buf.get_mut(..len), datagram.get(..len)) {
        to.copy_from_slice(from);
    }
    len
}

/// What [UdpSource](super::UdpSource) and [UdpSink](super::UdpSink) need of a [UdpPeers], so that they take it by
/// any reference: `&UdpPeers`, or `Arc<UdpPeers>` for connections on tasks of their own.
pub trait PeerTable: sealed::Table {}

impl<S: DatagramSocket, const PEERS: usize> PeerTable for UdpPeers<S, PEERS> {}

pub(super) mod sealed {
    use core::future::Future;
    use core::task::Waker;

    use ww_link::UDP_MAX_DATAGRAM_LEN;

    use super::super::{DatagramSocket, UdpError};
    use super::{Handover, Slot, UdpPeers};

    /// The table of a [UdpPeers], changed only under its mutex.
    pub struct State<A, const PEERS: usize> {
        pub(super) slots: [Slot<A>; PEERS],
        /// The handover buffer: a datagram received by one slot's source for another
        pub(super) buf: [u8; UDP_MAX_DATAGRAM_LEN],
        pub(super) handover: Handover,
        /// [UdpPeers::accept] was called: free slots without a source can be given to new hosts
        pub(super) listening: bool,
        pub(super) accept_waker: Option<Waker>,
        /// Datagrams routed so far, wrapping: when each slot was last heard from
        pub(super) tick: u32,
    }

    pub trait Table {
        type Socket: DatagramSocket;

        fn claim(&self, slot: usize);
        fn release(&self, slot: usize);
        fn socket(&self) -> &Self::Socket;
        /// The host `slot` sends to.
        fn send_to(
            &self,
            slot: usize,
        ) -> Result<
            <Self::Socket as DatagramSocket>::Addr,
            UdpError<<Self::Socket as DatagramSocket>::SendError>,
        >;
        fn read(
            &self,
            slot: usize,
            buf: &mut [u8],
        ) -> impl Future<Output = Result<usize, UdpError<<Self::Socket as DatagramSocket>::RecvError>>>;
        fn wait_connected(&self, slot: usize) -> impl Future<Output = ()>;
    }

    impl<S: DatagramSocket, const PEERS: usize> Table for UdpPeers<S, PEERS> {
        type Socket = S;

        fn claim(&self, slot: usize) {
            self.with(|t| t.claim(slot));
        }

        fn release(&self, slot: usize) {
            UdpPeers::release(self, slot);
        }

        fn socket(&self) -> &S {
            &self.socket
        }

        fn send_to(&self, slot: usize) -> Result<S::Addr, UdpError<S::SendError>> {
            UdpPeers::send_to(self, slot)
        }

        fn read(
            &self,
            slot: usize,
            buf: &mut [u8],
        ) -> impl Future<Output = Result<usize, UdpError<S::RecvError>>> {
            self.read_shared(slot, buf)
        }

        fn wait_connected(&self, slot: usize) -> impl Future<Output = ()> {
            self.wait_connected_shared(slot)
        }
    }
}
