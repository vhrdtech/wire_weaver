//! A board to call, in a `static`: what the tasks that call and the loop that sends share.

use core::cell::Cell;

use critical_section::Mutex;
use ww_client_server::ww_si::Millis;
use ww_link::WireVersion;

use super::call::Caller;
use super::error::Failure;
use super::links::PeerLink;
use super::session::Device;
use super::slot::{Claimed, Seen, Slot, Wakers};
use super::{CallError, LinkConfig};
use crate::server::EmbassyClock;

/// A board to call, for a `static`: `SLOTS` calls at a time, each request and answer at most `BYTES` long.
///
/// ```ignore
/// static THERMO: Peer<4, { thermo_client::SLOT_LEN }> = Peer::new();
/// ```
///
/// - The generated client makes calls through it, from any task: `Thermometer::new(&THERMO)`.
/// - One loop sends them: [Client](super::Client) on a board that only calls,
///   [Server::with_peers](crate::Server::with_peers) on one that is called itself. It gets [at](Self::at).
///
/// Of the tasks that wait for a free slot, the pool wakes four in their order. Any further ones look again every
/// millisecond.
///
/// `C` is the clock of the calls' timeouts, the same one as the loop's. The bytes are written where they lie, the
/// memory is `SLOTS * (BYTES + 40)` and about 100 more on a 32-bit MCU.
pub struct Peer<const SLOTS: usize, const BYTES: usize, C = EmbassyClock> {
    shared: Shared,
    slots: [Slot<[u8; BYTES]>; SLOTS],
    clock: C,
}

impl<const SLOTS: usize, const BYTES: usize> Peer<SLOTS, BYTES> {
    /// A board that isn't connected yet, with the time of embassy.
    #[expect(
        clippy::new_without_default,
        reason = "a static is made by a const fn, which a `Default` can't be"
    )]
    pub const fn new() -> Self {
        Self::with_clock(EmbassyClock)
    }
}

impl<const SLOTS: usize, const BYTES: usize, C> Peer<SLOTS, BYTES, C> {
    /// A board that isn't connected yet, with the time of `clock`.
    pub const fn with_clock(clock: C) -> Self {
        const {
            assert!(SLOTS > 0 && SLOTS <= 255, "a peer has 1 to 255 slots");
        }
        Self {
            shared: Shared::new(),
            slots: [const { Slot::new() }; SLOTS],
            clock,
        }
    }

    /// The board at `key` on a medium that several boards share, for the loop: on CAN its node id.
    ///
    /// One request at a time is sent and waits for its answer, unless
    /// [with_in_flight_max](PeerLink::with_in_flight_max) allows more: a node of a bus often has room for one.
    ///
    /// # Panics
    ///
    /// When another loop has this board already.
    pub fn at<K>(&self, key: impl Into<K>, config: LinkConfig) -> PeerLink<'_, K, SLOTS>
    where
        C: Sync,
    {
        PeerLink::new(self, key.into(), config, 1)
    }

    /// The only board on a line, such as a UART, for the loop. Every slot can have a request that waits for its
    /// answer.
    ///
    /// # Panics
    ///
    /// When another loop has this board already.
    pub fn on_line(&self, config: LinkConfig) -> PeerLink<'_, (), SLOTS>
    where
        C: Sync,
    {
        PeerLink::new(self, (), config, SLOTS)
    }

    /// What makes calls to this board; a generated client has one.
    pub fn caller(&self) -> Caller<'_, C>
    where
        C: Sync,
    {
        Caller::new(self, &self.clock)
    }
}

/// A [Peer] whatever its sizes and clock: the code that works on one is there once.
pub(super) trait Pool: Sync {
    fn shared(&self) -> &Shared;
    /// The slot `at`, `None` after the last one.
    fn slot(&self, at: usize) -> Option<&Slot>;
}

impl<const SLOTS: usize, const BYTES: usize, C: Sync> Pool for Peer<SLOTS, BYTES, C> {
    fn shared(&self) -> &Shared {
        &self.shared
    }

    fn slot(&self, at: usize) -> Option<&Slot> {
        self.slots.get(at).map(|slot| slot as &Slot)
    }
}

/// Every slot of a pool.
pub(super) fn slots(pool: &dyn Pool) -> impl Iterator<Item = &Slot> {
    (0..).map_while(|at| pool.slot(at))
}

/// The link to the board, as calls see it.
///
/// The first one is all zero: it keeps the bytes of a [Peer] out of flash, as the state of a slot does.
#[derive(Copy, Clone, Debug)]
#[repr(u8)]
pub(super) enum LinkState {
    /// There was none yet.
    Never,
    /// There is none: what a call returns at once.
    Down(Failure),
    Up {
        device: Device,
        call_timeout: Millis<u32>,
    },
}

/// Everything of a [Peer] but its slots.
pub(super) struct Shared {
    pub(super) wakers: Wakers,
    link: Mutex<Cell<LinkState>>,
    last_turn: Mutex<Cell<u32>>,
    has_loop: Mutex<Cell<bool>>,
}

impl Shared {
    const fn new() -> Self {
        Self {
            wakers: Wakers::new(),
            link: Mutex::new(Cell::new(LinkState::Never)),
            last_turn: Mutex::new(Cell::new(0)),
            has_loop: Mutex::new(Cell::new(false)),
        }
    }

    pub(super) fn link(&self) -> LinkState {
        critical_section::with(|cs| self.link.borrow(cs).get())
    }

    /// Changes the link and wakes the tasks that wait for it.
    pub(super) fn set_link(&self, link: LinkState) {
        critical_section::with(|cs| self.link.borrow(cs).set(link));
        self.wakers.wake_parked();
    }

    /// Says whether a loop has the pool from now on, and whether one had it before.
    pub(super) fn set_loop(&self, has_loop: bool) -> bool {
        critical_section::with(|cs| self.has_loop.borrow(cs).replace(has_loop))
    }

    fn next_turn(&self) -> u32 {
        critical_section::with(|cs| {
            let last = self.last_turn.borrow(cs);
            last.set(last.get().wrapping_add(1));
            last.get()
        })
    }
}

/// A slot for a call, and what the call has to know of the link.
pub(super) struct Room<'p> {
    pub(super) slot: Claimed<'p>,
    /// The longest message both sides take.
    pub(super) message_len_max: u32,
}

/// Takes a slot for a request of an item that is in the API since the wire version `since`; `None` when all are taken.
pub(super) fn claim<'p>(
    pool: &'p dyn Pool,
    since: Option<WireVersion>,
) -> Result<Option<Room<'p>>, Failure> {
    let shared = pool.shared();
    let device = match shared.link() {
        LinkState::Never => return Err(Failure::NotConnected),
        LinkState::Down(failure) => return Err(failure),
        LinkState::Up { device, .. } => device,
    };
    device.check(since)?;
    let turn = shared.next_turn();
    let claimed = slots(pool).find_map(|slot| slot.claim(&shared.wakers, turn));
    Ok(claimed.map(|slot| Room {
        slot,
        message_len_max: device.message_len_max,
    }))
}

/// Whether a request is sent and waits for its answer.
pub(super) fn is_any_sent(pool: &dyn Pool) -> bool {
    slots(pool).any(|slot| matches!(slot.look(), Seen::Waiting(_)))
}

/// Why there is no link, for a task that asks between calls.
pub(super) fn check(pool: &dyn Pool) -> Result<(), CallError<'static, core::convert::Infallible>> {
    match pool.shared().link() {
        LinkState::Never => Err(Failure::NotConnected.into()),
        LinkState::Down(failure) => Err(failure.into()),
        LinkState::Up { .. } => Ok(()),
    }
}
