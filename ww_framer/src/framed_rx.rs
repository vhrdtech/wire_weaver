use core::marker::PhantomData;
use core::ops::Range;

use shrink_wrap::BufReader;

use crate::pieces::{Extent, ReadHead, read_head, split_payload};
use crate::prefix::{FrameCtx, FramePrefix, FrameReport, MAX_PREFIX_LEN, NopPrefix, PrefixStats};
use crate::traits::{
    Checksum, FrameReader, Head, Header, MAX_COVERED_HEAD, MessageKind, RdError, Tail, packs,
};

/// Reassembles messages from frames, see the crate docs. `P` is the [frame prefix](crate::prefix) every frame
/// starts with, none by default: it is checked when a frame is staged, see [Self::stage].
///
/// # Senders
///
/// On a medium several senders share (CAN, a UDP socket bound to no peer), frames of different senders
/// interleave. `K` is the key that tells senders apart, as the medium gives it with each frame: on CAN the source
/// id and priority class, on UDP the peer address. It is `()` by default, for a medium with one sender.
///
/// The framer keeps `N` slots (1 by default), one per sender heard recently. Each slot holds its key, that
/// sender's split message being assembled and its prefix state ([SeqRx](crate::prefix::SeqRx) with
/// [SeqPrefix](crate::prefix::SeqPrefix)), so every key's frame counter is checked on its own. Frames are staged
/// with their key ([Self::stage_keyed], [Self::commit_staged_keyed]); [Self::stage] uses `K::default()`. Process
/// every frame (reassemble until [Self::message] is None) before staging the next one: unprocessed bytes of a
/// frame are dropped when a frame of another key is staged.
///
/// A frame whose key holds no slot takes the least recently heard one without a split message being assembled. When
/// every slot holds one:
///
/// - Without a frame prefix, the frame passes them: its whole messages are read in place, and only a
///   [Start](MessageKind::Start) in it takes the least recently heard slot. One slot is enough for an urgent message
///   of one frame that comes between the frames of a split one.
/// - With a prefix it takes the least recently heard slot at once, for the state of its sender's frame counter.
///
/// The split message of a slot taken this way is dropped and counted in [SlotStats::evicted]. The taken slot's prefix
/// state starts over, so the key's next frame is [FrameReport::Synced]; the prefix counters are kept. [Self::abort]
/// drops one key's split message, for a medium adapter that sees a lost frame the framer can't see.
pub struct FramedRx<'i, H: Head, C, T, P: FramePrefix = NopPrefix, K = (), const N: usize = 1> {
    /// Holds the slots' split messages and the staged frame.
    ///
    /// Layout: `[slot 0]..[slot N-2][slot N-1 assembled][processed frame bytes][unprocessed frame bytes][free]`.
    /// Slot `i` holds its split message at `assembly_buf[i * slot_len..]`, at most `slot_len` bytes. The last slot
    /// shares the rest of the buffer with the staged frame, which is held right after its assembled bytes. With
    /// one slot: `[assembled message bytes][processed][unprocessed][free]`.
    ///
    /// For example if assembly_buf is 1024B, and maximum re-assembled message is 512, it could be
    /// that message is almost ready (e.g., 511B) and a whole new packet comes.
    /// Immediately a message is ready and must be returned with the approach used.
    /// But remaining bytes from the packet must be stored somewhere in the mean-time as well.
    assembly_buf: &'i mut [u8],
    st: FramedRxState<H::UserKind, P::Rx, K, N, H::OutOfBand>,
    _phantom_c: PhantomData<fn() -> C>,
    _phantom_t: PhantomData<fn() -> T>,
}

/// Everything [FramedRx] holds apart from the assembly buffer itself, see [FramedRx::into_parts].
///
/// Allows to temporarily give the buffer back to its owner and re-create [FramedRx] later with
/// [FramedRx::from_parts], e.g. to implement an owned variant without duplicating the logic.
#[derive(Copy, Clone)]
pub struct FramedRxState<U, R = (), K = (), const N: usize = 1, O = ()> {
    /// Index of the next unprocessed staged byte.
    staging_pos: usize,
    /// Index one past the last staged byte. Data after this is free.
    staging_end: usize,
    /// Longest split message a slot holds, and the size of every slot but the last.
    slot_len: usize,
    /// What the buffer of an owned framer is now and may become, see [Grown].
    #[cfg(feature = "std")]
    grown: Grown,
    slots: [Slot<U, R, K>; N],
    /// Slot indices, the most recently heard first: `order[0]` is the slot of the frame being processed, unless that
    /// one is `passing`.
    order: [u8; N],
    /// The frame being processed has no slot, as each holds a split message.
    passing: Option<Passing<U, K>>,
    /// The prefix of the frame being processed, for the checksums of its messages.
    prefix: [u8; MAX_PREFIX_LEN],
    /// Frames shorter than their prefix, not counted by any slot's prefix state.
    too_short: u32,
    stats: SlotStats,
    /// The out-of-band head bits of the staged frame until its piece is read, see [Head::OutOfBand]. Always None
    /// for a head all in-band, whose frames say themselves where their pieces are.
    out_of_band: Option<O>,
}

/// One sender's state, see [FramedRx#senders].
#[derive(Copy, Clone)]
struct Slot<U, R, K> {
    /// None until a frame takes the slot.
    key: Option<K>,
    message: State<U>,
    /// The sender's prefix state, e.g. its frame counter.
    rx: R,
}

/// The sender of a frame without a slot, see [FramedRx#senders].
#[derive(Copy, Clone)]
struct Passing<U, K> {
    key: K,
    /// Never [State::Assembling]: that takes a slot.
    message: State<U>,
}

/// Split messages [FramedRx] dropped for its slots, see [FramedRx#senders]. Wrap around at `u32::MAX`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct SlotStats {
    /// Split messages dropped because another key took their slot.
    pub evicted: u32,
    /// Split messages dropped by [FramedRx::abort].
    pub aborted: u32,
}

impl<U: Copy, R, K, const N: usize, O> FramedRxState<U, R, K, N, O> {
    /// Same as [FramedRx::prefix_stats], without re-creating [FramedRx].
    pub fn prefix_stats<P: FramePrefix<Rx = R>>(&self) -> PrefixStats {
        let mut stats = PrefixStats {
            too_short: self.too_short,
            ..PrefixStats::default()
        };
        for slot in &self.slots {
            stats.add(&P::stats(&slot.rx));
        }
        stats
    }

    /// Same as [FramedRx::slot_stats], without re-creating [FramedRx].
    pub fn slot_stats(&self) -> SlotStats {
        self.stats
    }

    /// Same as [FramedRx::message_range], without re-creating [FramedRx].
    pub fn message_range(&self) -> Option<(U, Range<usize>)> {
        self.current().ready_range()
    }

    /// Index one past the last staged byte, `assembly_buf.len() - staged_end()` bytes are free.
    pub fn staged_end(&self) -> usize {
        self.staging_end
    }

    /// The key of the frame being processed, the one [FramedRx::keyed_message] returns. None before the first
    /// frame.
    pub fn current_key(&self) -> Option<K>
    where
        K: Copy,
    {
        match self.passing() {
            Some(passing) => Some(passing.key),
            None => self.slots[self.cur()].key,
        }
    }

    /// The sender of the frame being processed when it has no slot. Never one on a medium with one sender (`K` is
    /// `()`), whose framer has no code for it then.
    #[inline(always)]
    fn passing(&self) -> Option<&Passing<U, K>> {
        if size_of::<K>() == 0 {
            None
        } else {
            self.passing.as_ref()
        }
    }

    /// The message state of the frame being processed.
    #[inline(always)]
    fn current(&self) -> &State<U> {
        match self.passing() {
            Some(passing) => &passing.message,
            None => &self.slots[self.cur()].message,
        }
    }

    /// Same as [Self::current], to change it.
    #[inline(always)]
    fn current_mut(&mut self) -> &mut State<U> {
        let cur = self.cur();
        match &mut self.passing {
            Some(passing) if size_of::<K>() > 0 => &mut passing.message,
            _ => &mut self.slots[cur].message,
        }
    }

    /// The most recently heard slot. That of the frame being processed, unless it is [Self::passing].
    #[inline(always)]
    fn cur(&self) -> usize {
        if N == 1 { 0 } else { self.order[0] as usize }
    }

    /// Where the staged frame starts once everything before it is processed: right after the last slot's
    /// assembled bytes.
    #[inline(always)]
    fn staging_base(&self) -> usize {
        (N - 1) * self.stride() + self.slots[N - 1].message.assembled()
    }

    /// Bytes from one slot to the next in the buffer as it is now.
    #[inline(always)]
    fn stride(&self) -> usize {
        #[cfg(feature = "std")]
        return self.grown.stride;
        #[cfg(not(feature = "std"))]
        self.slot_len
    }
}

/// The buffer of a framer that owns it can be shorter than its limit, and its slots closer together: it follows
/// what is received. The limits (`slot_len`, `tail_max`) alone decide what is too long. A borrowed framer's buffer
/// has its full length from the start.
#[cfg(feature = "std")]
#[derive(Copy, Clone)]
struct Grown {
    /// Bytes from one slot to the next, at most `slot_len`.
    stride: usize,
    /// The longest the last slot and the staged frame get together.
    tail_max: usize,
}

/// For a framer that owns its buffer and lets it follow what is received.
#[cfg(feature = "std")]
impl<U: Copy, R, K, const N: usize, O> FramedRxState<U, R, K, N, O> {
    /// Move the slots `stride` bytes apart, at most `slot_len`, before the buffer gets its first bytes.
    pub(crate) fn start_at_stride(&mut self, stride: usize) {
        self.grown.stride = stride.min(self.slot_len);
        self.staging_pos = self.staging_base();
        self.staging_end = self.staging_pos;
    }

    /// Bytes from one slot to the next now, and the most they can be.
    pub(crate) fn strides(&self) -> (usize, usize) {
        (self.grown.stride, self.slot_len)
    }

    /// Bytes the last slot and the staged frame take now, and the most they can.
    pub(crate) fn tail(&self) -> (usize, usize) {
        (
            self.staging_end - (N - 1) * self.grown.stride,
            self.grown.tail_max,
        )
    }

    /// The longest split message in a slot once `more` staged bytes and those not processed yet are added to it.
    pub(crate) fn slot_need(&self, more: usize) -> usize {
        let assembled = self.slots.iter().map(|s| s.message.assembled()).max();
        assembled.unwrap_or(0) + (self.staging_end - self.staging_pos) + more
    }

    /// Whether the buffer holds nothing: no part of a message, no ready message and no staged byte.
    pub(crate) fn holds_nothing(&self) -> bool {
        self.staging_pos == self.staging_end
            && matches!(self.current(), State::Gap)
            && self.slots.iter().all(|s| matches!(s.message, State::Gap))
    }

    /// Copy what the framer holds from `from` to `to`, a buffer with its slots `stride` bytes apart, and go on
    /// there. `to` holds the tail and `stride` every message of a slot.
    pub(crate) fn relocate(&mut self, from: &[u8], to: &mut [u8], stride: usize) {
        let old = self.grown.stride;
        let (old_tail, tail) = ((N - 1) * old, (N - 1) * stride);
        for (i, slot) in self.slots.iter_mut().enumerate() {
            let held = match &mut slot.message {
                State::Gap => 0,
                State::Assembling { assembled, .. } => *assembled,
                // in place in the staged frame, or at the start of its slot
                State::Ready { start, len, .. } => {
                    if *start >= old_tail {
                        *start = *start - old_tail + tail;
                        0
                    } else {
                        *start = i * stride;
                        *len
                    }
                }
            };
            if i < N - 1 {
                to[i * stride..i * stride + held].copy_from_slice(&from[i * old..i * old + held]);
            }
        }
        if let Some(Passing {
            message: State::Ready { start, .. },
            ..
        }) = &mut self.passing
        {
            // always in place in the staged frame
            *start = *start - old_tail + tail;
        }
        let held = self.staging_end - old_tail;
        to[tail..tail + held].copy_from_slice(&from[old_tail..self.staging_end]);
        self.staging_pos = self.staging_pos - old_tail + tail;
        self.staging_end = tail + held;
        self.grown.stride = stride;
    }
}

impl<U: Copy, R, K, O> FramedRxState<U, R, K, 1, O> {
    /// Same as [FramedRx::carry], with the assembly buffer it belongs to.
    pub fn carry<'b, P: FramePrefix<Rx = R>>(&self, assembly_buf: &'b [u8]) -> Carry<'b, U> {
        let slot = &self.slots[0];
        let (partial, from) = match slot.message {
            State::Assembling {
                user_kind,
                assembled,
                total,
            } => (
                Some((user_kind, total, &assembly_buf[..assembled])),
                assembled,
            ),
            State::Gap | State::Ready { .. } => (None, 0),
        };
        Carry {
            partial,
            // a frame that passes the slot is another sender's
            staged: match self.passing() {
                Some(_) => &[],
                None => &assembly_buf[self.staging_pos.max(from)..self.staging_end],
            },
            next_frame: P::expected(&slot.rx),
        }
    }
}

/// What a [FramedRx] holds between frames that another one can go on from, e.g. in another process taking over the
/// medium mid-stream (CLT-44): the split message assembled so far and the frame its sender's counter is at. Taken
/// with [FramedRx::carry] once every ready message was taken out (reassemble until [FramedRx::message] is None).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Carry<'a, U> {
    /// A split message being assembled: its user kind, its total length and the bytes received so far
    pub partial: Option<(U, usize, &'a [u8])>,
    /// Staged bytes not processed yet (empty after a frame was reassembled to the end)
    pub staged: &'a [u8],
    /// The frame expected next, with a counting [prefix](crate::prefix) that has seen a frame
    pub next_frame: Option<FrameCtx>,
}

#[derive(Copy, Clone)]
enum State<U> {
    /// No message is being assembled, nothing is ready.
    Gap,
    /// A split message is being assembled over several frames.
    /// Bytes received so far are held at the start of the slot's part of the assembly buffer, `assembled` long.
    Assembling {
        user_kind: U,
        assembled: usize,
        total: usize,
    },
    /// A message is ready and held at `assembly_buf[start..start + len]`.
    /// `start` is the start of the slot for re-assembled messages, in-place inside staged frame for Full messages.
    /// Only the slot of the frame being processed is ever Ready.
    Ready {
        user_kind: U,
        start: usize,
        len: usize,
    },
}

impl<U: Copy> State<U> {
    fn ready_range(&self) -> Option<(U, Range<usize>)> {
        match *self {
            State::Ready {
                user_kind,
                start,
                len,
            } => Some((user_kind, start..start + len)),
            _ => None,
        }
    }

    #[inline(always)]
    fn assembled(&self) -> usize {
        match *self {
            State::Assembling { assembled, .. } => assembled,
            State::Gap | State::Ready { .. } => 0,
        }
    }
}

impl<'i, H: Head, C: Checksum, T: Tail, P: FramePrefix, K: Copy + PartialEq, const N: usize>
    FramedRx<'i, H, C, T, P, K, N>
where
    H::UserKind: Copy + PartialEq,
{
    /// Create new framer with one slot from the provided assembly buffer.
    /// Buffer must hold at least one maximum re-assembled message + one maximum frame.
    pub fn new(assembly_buf: &'i mut [u8]) -> Self {
        const {
            assert!(
                N == 1,
                "FramedRx::new makes one slot, use FramedRx::with_slots"
            )
        };
        // to catch obviously way too small buffers, can't know user message size here
        debug_assert!(assembly_buf.len() >= H::MIN_FRAME_SIZE);
        let slot_len = assembly_buf.len();
        Self::build(assembly_buf, slot_len)
    }

    /// Create new framer with `N` slots of `slot_len` bytes each, see [FramedRx#senders]: `slot_len` is the longest
    /// split message a sender can send. Buffer must hold `N * slot_len` + one maximum frame.
    pub fn with_slots(assembly_buf: &'i mut [u8], slot_len: usize) -> Self {
        assert!(
            assembly_buf.len() >= N * slot_len + H::MIN_FRAME_SIZE,
            "the assembly buffer holds N slots and a frame"
        );
        Self::build(assembly_buf, slot_len)
    }

    fn build(assembly_buf: &'i mut [u8], slot_len: usize) -> Self {
        #[cfg(feature = "std")]
        let tail_max = assembly_buf.len() - (N - 1) * slot_len;
        FramedRx {
            assembly_buf,
            st: Self::state(
                slot_len,
                #[cfg(feature = "std")]
                tail_max,
            ),
            _phantom_c: PhantomData,
            _phantom_t: PhantomData,
        }
    }

    /// The state of a framer that holds nothing: `tail_max` is the length of the buffer after the slots but the
    /// last.
    #[inline(always)]
    pub(crate) fn state(
        slot_len: usize,
        #[cfg(feature = "std")] tail_max: usize,
    ) -> FramedRxState<H::UserKind, P::Rx, K, N, H::OutOfBand> {
        const { assert!(P::LEN <= MAX_PREFIX_LEN) };
        const { assert!(H::MAX_HEAD_SIZE <= MAX_COVERED_HEAD) };
        const { assert!(N >= 1 && N <= 256, "FramedRx has 1 to 256 slots") };
        let mut order = [0u8; N];
        for (i, o) in order.iter_mut().enumerate() {
            *o = i as u8;
        }
        let base = (N - 1) * slot_len;
        FramedRxState {
            staging_pos: base,
            staging_end: base,
            slot_len,
            #[cfg(feature = "std")]
            grown: Grown {
                stride: slot_len,
                tail_max,
            },
            slots: [Slot {
                key: None,
                message: State::Gap,
                rx: P::Rx::default(),
            }; N],
            order,
            passing: None,
            prefix: [0; MAX_PREFIX_LEN],
            too_short: 0,
            stats: SlotStats::default(),
            out_of_band: None,
        }
    }

    /// Re-create framer from the same assembly buffer and state previously obtained from [Self::into_parts].
    pub fn from_parts(
        assembly_buf: &'i mut [u8],
        parts: FramedRxState<H::UserKind, P::Rx, K, N, H::OutOfBand>,
    ) -> Self {
        FramedRx {
            assembly_buf,
            st: parts,
            _phantom_c: PhantomData,
            _phantom_t: PhantomData,
        }
    }

    /// Release the assembly buffer, keeping all the state needed to continue later with [Self::from_parts].
    pub fn into_parts(self) -> FramedRxState<H::UserKind, P::Rx, K, N, H::OutOfBand> {
        self.st
    }

    /// Drop everything staged and any partially assembled or ready message of every slot,
    /// e.g., after the medium was disconnected. The next frame's prefix is taken as the new reference
    /// ([Self::resync]), the prefix counters are kept.
    pub fn reset(&mut self) {
        for slot in &mut self.st.slots {
            slot.message = State::Gap;
            P::resync(&mut slot.rx);
        }
        self.st.passing = None;
        self.st.staging_pos = self.st.staging_base();
        self.st.staging_end = self.st.staging_pos;
        self.st.out_of_band = None;
    }

    /// Take the next frame's prefix as the reference, whatever its counter and epoch, in every slot, e.g. when a
    /// new peer may be sending. No-op without a prefix.
    pub fn resync(&mut self) {
        for slot in &mut self.st.slots {
            P::resync(&mut slot.rx);
        }
    }

    /// Drop the split message being assembled for `key`, counted in [SlotStats::aborted], e.g. when a medium
    /// adapter sees that a frame of it was lost. Call between frames. Returns whether there was one.
    pub fn abort(&mut self, key: K) -> bool {
        let Some(pos) = self.position(key) else {
            return false;
        };
        let slot = &mut self.st.slots[self.st.order[pos] as usize];
        if !matches!(slot.message, State::Assembling { .. }) {
            return false;
        }
        slot.message = State::Gap;
        self.st.stats.aborted = self.st.stats.aborted.wrapping_add(1);
        true
    }

    /// `key`'s sender started a new session (e.g., its link hello): drop its message being assembled and take its
    /// next frame's prefix as the reference, whatever its counter and epoch. Other senders' messages and references
    /// are kept; on a medium of one sender it is [Self::reset]. Call between frames.
    pub fn restart(&mut self, key: K) {
        let is_current = self.st.current_key() == Some(key);
        if let Some(pos) = self.position(key) {
            let slot = &mut self.st.slots[self.st.order[pos] as usize];
            slot.message = State::Gap;
            P::resync(&mut slot.rx);
        }
        if is_current {
            // what is left staged of its frame before goes too
            *self.st.current_mut() = State::Gap;
            self.compact();
        }
    }

    /// What was found in frame prefixes so far, summed over every slot, all zeros without a prefix.
    pub fn prefix_stats(&self) -> PrefixStats {
        self.st.prefix_stats::<P>()
    }

    /// Split messages dropped for slots so far, see [FramedRx#senders].
    pub fn slot_stats(&self) -> SlotStats {
        self.st.stats
    }

    /// Position in `order` of the most recently heard slot of `key`.
    #[inline(always)]
    fn position(&self, key: K) -> Option<usize> {
        (0..N).find(|&p| self.st.slots[self.st.order[p] as usize].key == Some(key))
    }

    /// Whether a frame without a slot may pass the slots that hold split messages, see [FramedRx#senders].
    const PASSES: bool = P::LEN == 0 && size_of::<K>() > 0;

    /// Make `key` the sender of the frame being processed, with its slot, one taken for it, or none (see
    /// [FramedRx#senders]). Returns whether the frame before was not this sender's.
    #[inline(always)]
    fn select(&mut self, key: K) -> bool {
        if self.st.current_key() == Some(key) {
            return false;
        }
        // a message of the frame before that was not taken out is dropped with that frame
        if let State::Ready { .. } = self.st.current() {
            *self.st.current_mut() = State::Gap;
        }
        self.st.passing = None;
        if let Some(pos) = self.position(key) {
            self.st.order[..=pos].rotate_right(1);
            return true;
        }
        match self.idle_position() {
            None if Self::PASSES => {
                self.st.passing = Some(Passing {
                    key,
                    message: State::Gap,
                });
            }
            pos => self.take_slot(key, pos.unwrap_or(N - 1)),
        }
        true
    }

    /// Position in `order` of the least recently heard slot without a split message.
    #[inline(always)]
    fn idle_position(&self) -> Option<usize> {
        (0..N).rev().find(|&p| {
            !matches!(
                self.st.slots[self.st.order[p] as usize].message,
                State::Assembling { .. }
            )
        })
    }

    /// Give `key` the slot at `pos` in `order` and make it the one of the frame being processed. A split message in
    /// it is dropped.
    #[inline(always)]
    fn take_slot(&mut self, key: K, pos: usize) {
        let slot = &mut self.st.slots[self.st.order[pos] as usize];
        if matches!(slot.message, State::Assembling { .. }) {
            self.st.stats.evicted = self.st.stats.evicted.wrapping_add(1);
        }
        slot.key = Some(key);
        slot.message = State::Gap;
        P::resync(&mut slot.rx);
        self.st.order[..=pos].rotate_right(1);
    }

    /// Check the prefix of a frame about to be staged (`prefix` is exactly [FramePrefix::LEN] long) against the
    /// state of the frame's slot. On success the prefix is kept for the checksums of this frame's messages and a
    /// message being assembled is dropped if the frame can't continue it.
    #[inline(always)]
    fn check_prefix(&mut self, prefix: &[u8]) -> FrameReport {
        let cur = self.st.cur();
        let report = P::read(&mut self.st.slots[cur].rx, prefix);
        if P::LEN == 0 {
            return report;
        }
        if !report.is_dropped() {
            self.st.prefix[..P::LEN].copy_from_slice(prefix);
            if report.breaks_message()
                && matches!(self.st.slots[cur].message, State::Assembling { .. })
            {
                self.st.slots[cur].message = State::Gap;
            }
        }
        report
    }

    /// Count a frame shorter than its prefix.
    fn too_short(&mut self) -> FrameReport {
        self.st.too_short = self.st.too_short.wrapping_add(1);
        FrameReport::TooShort
    }

    /// Returns the number of bytes that can be staged
    pub fn free(&self) -> usize {
        self.assembly_buf.len() - self.st.staging_end
    }

    /// Call with a next received frame, then call [Self::reassemble] and
    /// [Self::message] in a loop until getting None. Stages the frame under `K::default()`, see
    /// [Self::stage_keyed].
    ///
    /// Note that frame sizes are significant and must be preserved, not all frames are of maximum length.
    /// This is trivial in, e.g., USB, CAN.
    ///
    /// The frame's [prefix](crate::prefix) is checked here: the report says what was found, a frame it marks as
    /// [dropped](FrameReport::is_dropped) is not staged. With a prefix, process every frame (reassemble until
    /// [Self::message] is None) before staging the next one.
    ///
    /// Returns Err(()) if there is not enough space.
    pub fn stage(&mut self, frame: &[u8]) -> Result<FrameReport, ()>
    where
        K: Default,
    {
        self.stage_keyed(K::default(), frame)
    }

    /// Same as [Self::stage], for a frame of the sender `key` (see [FramedRx#senders]).
    pub fn stage_keyed(&mut self, key: K, frame: &[u8]) -> Result<FrameReport, ()> {
        self.stage_with(key, H::OutOfBand::default(), frame)
    }

    /// Same as [Self::stage_keyed], for a frame whose head bits came out of band ([Head::OutOfBand]).
    pub fn stage_with(
        &mut self,
        key: K,
        out_of_band: H::OutOfBand,
        frame: &[u8],
    ) -> Result<FrameReport, ()> {
        if frame.len() < P::LEN {
            return Ok(self.too_short());
        }
        // unprocessed bytes of the frame before belong to another sender, or with heads out of band to another head
        if self.select(key) || !packs::<H>() {
            self.st.staging_pos = self.st.staging_end;
            self.compact();
        }

        let (prefix, body) = frame.split_at(P::LEN);
        if body.len() > self.free() {
            return Err(());
        }
        let report = self.check_prefix(prefix);
        if report.is_dropped() {
            return Ok(report);
        }
        let end = self.st.staging_end;
        self.assembly_buf[end..end + body.len()].copy_from_slice(body);
        self.st.staging_end += body.len();
        self.staged(out_of_band);
        Ok(report)
    }

    /// Free part of the assembly buffer, to receive a frame into directly instead of copying it
    /// with [Self::stage]. Then call [Self::commit_staged] with the received length.
    ///
    /// Nothing is staged until committed, so dropping a half-done read (e.g., a cancelled future) is fine.
    pub fn staging_buf(&mut self) -> &mut [u8] {
        &mut self.assembly_buf[self.st.staging_end..]
    }

    /// Stage `len` bytes previously written into [Self::staging_buf] under `K::default()`, checking the prefix as
    /// [Self::stage] does.
    ///
    /// Returns Err(()) if `len` is more than was available.
    pub fn commit_staged(&mut self, len: usize) -> Result<FrameReport, ()>
    where
        K: Default,
    {
        self.commit_staged_keyed(K::default(), len)
    }

    /// Same as [Self::commit_staged], for a frame of the sender `key` (see [FramedRx#senders]).
    pub fn commit_staged_keyed(&mut self, key: K, len: usize) -> Result<FrameReport, ()> {
        self.commit_staged_with(key, H::OutOfBand::default(), len)
    }

    /// Same as [Self::commit_staged_keyed], for a frame whose head bits came out of band ([Head::OutOfBand]).
    pub fn commit_staged_with(
        &mut self,
        key: K,
        out_of_band: H::OutOfBand,
        len: usize,
    ) -> Result<FrameReport, ()> {
        if len > self.free() {
            return Err(());
        }
        if len < P::LEN {
            return Ok(self.too_short());
        }
        let start = self.st.staging_end;
        // unprocessed bytes of the frame before belong to another sender, or with heads out of band to another head
        if self.select(key) || !packs::<H>() {
            self.st.staging_pos = start;
        }

        // copied out, check_prefix needs self
        let mut frame_prefix = [0u8; MAX_PREFIX_LEN];
        frame_prefix[..P::LEN].copy_from_slice(&self.assembly_buf[start..start + P::LEN]);
        let report = self.check_prefix(&frame_prefix[..P::LEN]);
        if report.is_dropped() {
            return Ok(report);
        }
        if P::LEN > 0 && self.st.staging_pos != start {
            // bytes of an earlier frame are still waiting: close up behind them
            self.assembly_buf
                .copy_within(start + P::LEN..start + len, start);
            self.st.staging_end += len - P::LEN;
        } else {
            // everything before was processed, skip the prefix in place
            self.st.staging_pos += P::LEN;
            self.st.staging_end += len;
        }
        self.staged(out_of_band);
        Ok(report)
    }

    /// A frame was staged with these out-of-band head bits: its piece is read next, even with no byte in it.
    #[inline(always)]
    fn staged(&mut self, out_of_band: H::OutOfBand) {
        if !packs::<H>() {
            self.st.out_of_band = Some(out_of_band);
        }
    }

    /// Process staged bytes until a message is ready, staged frame is exhausted or more data is
    /// needed to complete a message (returns cleanly, retry after staging more).
    /// Discards previously ready message (if any).
    ///
    /// On any error, remaining bytes of the current frame are skipped at once.
    pub fn reassemble(&mut self) {
        // consume previously returned message
        if let State::Ready { .. } = self.st.current() {
            *self.st.current_mut() = State::Gap;
        }
        loop {
            let done = if packs::<H>() {
                self.st.staging_pos >= self.st.staging_end
            } else {
                // one piece per frame, which can have no byte
                self.st.out_of_band.is_none()
            };
            if done {
                self.compact();
                return;
            }
            let step = self.process_next();
            if !packs::<H>() && !matches!(step, Step::Again) {
                // the frame's only piece was read
                self.st.out_of_band = None;
            }
            match step {
                Step::Ready => return,
                Step::Next | Step::Again => continue,
                Step::SkipFrame => {
                    self.st.staging_pos = self.st.staging_end;
                    self.compact();
                    return;
                }
                Step::NeedMoreData => {
                    self.compact_partial();
                    return;
                }
            }
        }
    }

    /// Intended use:
    /// ```ignore
    /// rx.stage(frame)?;
    /// loop {
    ///     rx.reassemble();
    ///     let Some((kind, message)) = self.message() else {
    ///         break;
    ///     }
    /// }
    /// ```
    pub fn message(&self) -> Option<(H::UserKind, &[u8])> {
        self.message_range()
            .map(|(user_kind, range)| (user_kind, &self.assembly_buf[range]))
    }

    /// Same as [Self::message], with the key of the sender it came from.
    pub fn keyed_message(&self) -> Option<(K, H::UserKind, &[u8])> {
        let key = self.st.current_key()?;
        self.message()
            .map(|(user_kind, message)| (key, user_kind, message))
    }

    /// Same as [Self::message], but returns the location of a ready message inside the assembly buffer.
    pub fn message_range(&self) -> Option<(H::UserKind, Range<usize>)> {
        self.st.message_range()
    }

    /// Reset staging area to right after assembled bytes, when frame is fully processed.
    #[inline(never)]
    fn compact(&mut self) {
        let base = self.st.staging_base();
        self.st.staging_pos = base;
        self.st.staging_end = base;
    }

    /// Move incomplete message bytes down to right after assembled bytes, so that as much space
    /// as possible is available for the next frame.
    fn compact_partial(&mut self) {
        let base = self.st.staging_base();
        if self.st.staging_pos > base {
            self.assembly_buf
                .copy_within(self.st.staging_pos..self.st.staging_end, base);
            self.st.staging_end -= self.st.staging_pos - base;
            self.st.staging_pos = base;
        }
    }

    /// Whether a Full message can fit into the buffer at all, once everything is compacted:
    /// `[slots][head][payload + checksum + tail]`
    fn can_ever_fit(&self, head_len: usize, rest: usize) -> bool {
        #[cfg(feature = "std")]
        let end = (N - 1) * self.st.stride() + self.st.grown.tail_max;
        #[cfg(not(feature = "std"))]
        let end = self.assembly_buf.len();
        self.st.staging_base() + head_len + rest <= end
    }

    fn process_next(&mut self) -> Step {
        // the same head and extent reading as `pieces()`, so the two can't drift
        let ReadHead {
            kind,
            user_kind,
            len,
            len_in_head,
            head_len,
            left: frame_left,
        } = match read_head::<H, C, T>(
            &self.assembly_buf[self.st.staging_pos..self.st.staging_end],
            self.st.out_of_band.unwrap_or_default(),
        ) {
            Ok(h) => h,
            // a head out of band comes with its frame, the next one doesn't add to it
            Err(RdError::NeedMoreData) if packs::<H>() => return Step::NeedMoreData,
            // the frame's padding, or a bad head: the rest of the frame holds nothing to read
            Err(_) => return Step::SkipFrame,
        };
        let staging_pos = self.st.staging_pos;
        let payload_start = staging_pos + head_len;
        let cur = self.st.cur();
        // where the slot's split message is held
        let slot_start = cur * self.st.stride();

        match (self.st.current(), kind) {
            (State::Gap, MessageKind::Full) => {
                let rest = Extent::of::<C, T>(MessageKind::Full, len).rest();
                if rest > frame_left {
                    return if self.can_ever_fit(head_len, rest) {
                        Step::NeedMoreData
                    } else {
                        Step::SkipFrame
                    };
                }
                let message = &self.assembly_buf[payload_start..payload_start + len];
                let mut rd =
                    BufReader::new(&self.assembly_buf[payload_start + len..self.st.staging_end]);
                // checksum and tail are fixed length and already checked to be present
                let header = Header::new(
                    C::LEN_BYTES_FULL > 0,
                    &self.st.prefix[..P::LEN],
                    &self.assembly_buf[staging_pos..payload_start],
                );
                match C::read(header.get(), message, false, &mut rd).and_then(|_| T::read(&mut rd))
                {
                    Ok(_) => {}
                    Err(RdError::ChecksumMismatch) => {
                        // frames are protected by the medium, so this is not corruption, but
                        // e.g. a stale message: skip just this one and carry on with the frame
                        self.st.staging_pos = payload_start + rest;
                        return Step::Next;
                    }
                    Err(_) => return Step::SkipFrame,
                }
                self.st.staging_pos = payload_start + rest;
                *self.st.current_mut() = State::Ready {
                    user_kind,
                    start: payload_start,
                    len,
                };
                Step::Ready
            }
            (State::Gap, MessageKind::Start) => {
                // Start extends till the end of the frame or its padding
                if len > self.st.slot_len {
                    return Step::SkipFrame;
                }
                let Some(payload) = split_payload::<H, C, T>(frame_left, Some(len)) else {
                    return Step::SkipFrame;
                };
                if Self::PASSES
                    && let Some(Passing { key, .. }) = self.st.passing.take()
                {
                    // it needs a slot now, `cur` is another one after that
                    self.take_slot(key, self.idle_position().unwrap_or(N - 1));
                    return Step::Again;
                }
                self.assembly_buf
                    .copy_within(payload_start..payload_start + payload, slot_start);
                self.st.staging_pos = self.st.staging_end;
                self.st.slots[cur].message = State::Assembling {
                    user_kind,
                    assembled: payload,
                    total: len,
                };
                Step::Next
            }
            (State::Gap, MessageKind::Continue) => {
                // lost Start; Continue spans till the end of the frame, nothing else to recover
                Step::SkipFrame
            }
            (State::Gap, MessageKind::End) => {
                // lost Start; skip just this message and carry on with the rest of the frame
                let rest = Extent::of::<C, T>(MessageKind::End, len).rest();
                if rest > frame_left {
                    // End must fit into one frame
                    return Step::SkipFrame;
                }
                self.st.staging_pos = payload_start + rest;
                Step::Next
            }
            (
                &State::Assembling {
                    user_kind: uk,
                    assembled,
                    total,
                },
                MessageKind::Continue,
            ) => {
                // Continue extends till the end of the frame or its padding
                let remaining = total - assembled;
                // a lost frame without a length in the head shows at the End
                if uk != user_kind || (len_in_head && len != remaining) {
                    // some frame in between was lost, this Continue belongs to another message
                    self.st.slots[cur].message = State::Gap;
                    return Step::SkipFrame;
                }
                let Some(payload) = split_payload::<H, C, T>(frame_left, Some(remaining)) else {
                    self.st.slots[cur].message = State::Gap;
                    return Step::SkipFrame;
                };
                self.assembly_buf.copy_within(
                    payload_start..payload_start + payload,
                    slot_start + assembled,
                );
                self.st.staging_pos = self.st.staging_end;
                self.st.slots[cur].message = State::Assembling {
                    user_kind,
                    assembled: assembled + payload,
                    total,
                };
                Step::Next
            }
            (
                &State::Assembling {
                    user_kind: uk,
                    assembled,
                    total,
                },
                MessageKind::End,
            ) => {
                let remaining = total - assembled;
                if uk != user_kind || len != remaining {
                    // some frame in between was lost, this End belongs to another message:
                    // drop what was assembled and re-process it from Gap (skips just this message)
                    self.st.slots[cur].message = State::Gap;
                    return Step::Again;
                }
                // remaining == len, checked above
                let rest = Extent::of::<C, T>(MessageKind::End, len).rest();
                if rest > frame_left {
                    // End must fit into one frame together with checksum and tail
                    self.st.slots[cur].message = State::Gap;
                    return Step::SkipFrame;
                }
                // copied out before the payload is moved over it
                let header = Header::new(
                    C::LEN_BYTES_SPLIT > 0,
                    &self.st.prefix[..P::LEN],
                    &self.assembly_buf[staging_pos..payload_start],
                );
                self.assembly_buf.copy_within(
                    payload_start..payload_start + remaining,
                    slot_start + assembled,
                );
                let after_payload = payload_start + remaining;
                let message = &self.assembly_buf[slot_start..slot_start + total];
                let mut rd = BufReader::new(&self.assembly_buf[after_payload..self.st.staging_end]);
                // checksum and tail are fixed length and already checked to be present
                match C::read(header.get(), message, true, &mut rd).and_then(|_| T::read(&mut rd)) {
                    Ok(_) => {}
                    Err(RdError::ChecksumMismatch) => {
                        // frames are protected by the medium, so this is not corruption, but a
                        // lost or reordered frame of this message: drop what was assembled,
                        // skip just this End and carry on with the rest of the frame
                        self.st.slots[cur].message = State::Gap;
                        self.st.staging_pos = payload_start + rest;
                        return Step::Next;
                    }
                    Err(_) => {
                        self.st.slots[cur].message = State::Gap;
                        return Step::SkipFrame;
                    }
                }
                self.st.staging_pos = payload_start + rest;
                self.st.slots[cur].message = State::Ready {
                    user_kind,
                    start: slot_start,
                    len: total,
                };
                Step::Ready
            }
            (State::Assembling { .. }, MessageKind::Full | MessageKind::Start) => {
                // lost End of the previous message, drop it and re-process this one from Gap
                self.st.slots[cur].message = State::Gap;
                Step::Again
            }
            // Ready is consumed at reassemble() start
            (State::Ready { .. }, _) => unreachable!(),
        }
    }
}

impl<'i, H: Head, C: Checksum, T: Tail, P: FramePrefix, K: Copy + PartialEq + Default>
    FramedRx<'i, H, C, T, P, K>
where
    H::UserKind: Copy + PartialEq,
{
    /// What another framer needs to go on from here, see [Carry]. One slot only: a carry is one sender's.
    pub fn carry(&self) -> Carry<'_, H::UserKind> {
        self.st.carry::<P>(self.assembly_buf)
    }

    /// Go on from another framer's [Carry]: what it had assembled and staged is taken in, its next frame is the one
    /// expected. Drops what this one had. Err(()) when it doesn't fit into the assembly buffer (the framer is reset
    /// then).
    pub fn continue_from(&mut self, carry: &Carry<'_, H::UserKind>) -> Result<(), ()> {
        self.reset();
        let assembled = carry.partial.map_or(0, |(_, _, bytes)| bytes.len());
        let end = assembled + carry.staged.len();
        if end > self.assembly_buf.len()
            || carry
                .partial
                .is_some_and(|(_, total, _)| total > self.st.slot_len || total <= assembled)
        {
            return Err(());
        }
        let slot = &mut self.st.slots[0];
        // the carry is the unkeyed sender's: its frames go on in this slot, not in one taken afresh
        slot.key = Some(K::default());
        if let Some((user_kind, total, bytes)) = carry.partial {
            self.assembly_buf[..assembled].copy_from_slice(bytes);
            slot.message = State::Assembling {
                user_kind,
                assembled,
                total,
            };
        }
        self.assembly_buf[assembled..end].copy_from_slice(carry.staged);
        self.st.staging_pos = assembled;
        self.st.staging_end = end;
        if let Some(next) = carry.next_frame {
            P::continue_at(&mut slot.rx, next);
        }
        Ok(())
    }
}

enum Step {
    /// Message is ready, stop processing
    Ready,
    /// Continue with the next message in the frame
    Next,
    /// Read the same piece again, from the slot's new state
    Again,
    /// Error encountered, skip the rest of the frame
    SkipFrame,
    /// Message is incomplete, keep its bytes and wait for the next frame
    NeedMoreData,
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix, K: Copy + PartialEq, const N: usize> FrameReader
    for FramedRx<'_, H, C, T, P, K, N>
where
    H::UserKind: Copy + PartialEq,
{
    type UserKind = H::UserKind;
    type Key = K;
    type OutOfBand = H::OutOfBand;

    #[inline(always)]
    fn reset(&mut self) {
        FramedRx::reset(self);
    }

    #[inline(always)]
    fn free(&self) -> usize {
        FramedRx::free(self)
    }

    #[inline(always)]
    fn staging_buf(&mut self) -> &mut [u8] {
        FramedRx::staging_buf(self)
    }

    #[inline(always)]
    fn commit_staged_with(
        &mut self,
        key: K,
        out_of_band: H::OutOfBand,
        len: usize,
    ) -> Result<FrameReport, ()> {
        FramedRx::commit_staged_with(self, key, out_of_band, len)
    }

    #[inline(always)]
    fn reassemble(&mut self) {
        FramedRx::reassemble(self);
    }

    #[inline(always)]
    fn message(&self) -> Option<(H::UserKind, &[u8])> {
        FramedRx::message(self)
    }

    #[inline(always)]
    fn keyed_message(&self) -> Option<(K, H::UserKind, &[u8])> {
        FramedRx::keyed_message(self)
    }

    #[inline(always)]
    fn restart(&mut self, key: K) {
        FramedRx::restart(self, key);
    }

    #[inline(always)]
    fn abort(&mut self, key: K) -> bool {
        FramedRx::abort(self, key)
    }

    #[inline(always)]
    fn prefix_stats(&self) -> PrefixStats {
        FramedRx::prefix_stats(self)
    }

    #[inline(always)]
    fn slot_stats(&self) -> SlotStats {
        FramedRx::slot_stats(self)
    }
}

#[cfg(test)]
mod tests {
    use super::FramedRx;
    use crate::Tx;
    use crate::framed::U2Head;
    use crate::tests::common::*;
    use crate::traits::{ByteTail, NopChecksum, NopTail};

    type TestRx<'i> = FramedRx<'i, U2Head, NopChecksum, NopTail>;
    type TestTx<'i> = Tx<'i, U2Head, NopChecksum, NopTail>;

    type CheckedRx<'i> = FramedRx<'i, U2Head, XorChecksum, ByteTail<0xEE>>;

    /// Same as [feed], but for [CheckedRx].
    fn feed_checked(rx: &mut CheckedRx<'_>, frame: &[u8], expected: &[(u8, &[u8])]) {
        rx.stage(frame).unwrap();
        for (i, (kind, msg)) in expected.iter().enumerate() {
            rx.reassemble();
            let got = rx.message();
            assert_eq!(
                got,
                Some((*kind, *msg)),
                "message #{i} of frame {frame:02x?}"
            );
        }
        rx.reassemble();
        assert_eq!(rx.message(), None, "extra message after frame {frame:02x?}");
    }

    /// Stage one frame and assert exactly `expected` messages come out of it.
    fn feed(rx: &mut TestRx<'_>, frame: &[u8], expected: &[(u8, &[u8])]) {
        rx.stage(frame).unwrap();
        for (i, (kind, msg)) in expected.iter().enumerate() {
            rx.reassemble();
            let got = rx.message();
            assert_eq!(
                got,
                Some((*kind, *msg)),
                "message #{i} of frame {frame:02x?}"
            );
        }
        rx.reassemble();
        assert_eq!(rx.message(), None, "extra message after frame {frame:02x?}");
    }

    #[test]
    fn empty_and_extended_user_kind() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[FULL_0], &[(0, &[])]);
        feed(&mut rx, &FULL_0_UK255, &[(255, &[])]);
        assert_eq!(rx.free(), 16);
    }

    #[test]
    fn full_message_in_place() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[FULL_4, 1, 2, 3, 4], &[(0, &[1, 2, 3, 4])]);
    }

    #[test]
    fn several_full_messages_in_one_frame() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(
            &mut rx,
            &[FULL_4, 1, 2, 3, 4, FULL_0, FULL_4_UK1, 5, 6, 7, 8],
            &[(0, &[1, 2, 3, 4]), (0, &[]), (1, &[5, 6, 7, 8])],
        );
    }

    #[test]
    fn split_start_end() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[START_4, 0xAA, 0xBB, 0xCC], &[]);
        feed(&mut rx, &[END_1, 0xDD], &[(0, &[0xAA, 0xBB, 0xCC, 0xDD])]);
    }

    #[test]
    fn split_with_continue() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[START_7, 1, 2, 3], &[]);
        feed(&mut rx, &[CONT_4, 4, 5, 6], &[]);
        feed(&mut rx, &[END_1, 7], &[(0, &[1, 2, 3, 4, 5, 6, 7])]);
    }

    #[test]
    fn end_followed_by_full_in_same_frame() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[START_4, 1, 2, 3], &[]);
        feed(
            &mut rx,
            &[END_1, 4, FULL_0, FULL_4, 5, 6, 7, 8],
            &[(0, &[1, 2, 3, 4]), (0, &[]), (0, &[5, 6, 7, 8])],
        );
    }

    #[test]
    fn full_followed_by_start_in_same_frame() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[FULL_0, START_4, 1, 2], &[(0, &[])]);
        feed(&mut rx, &[END_2, 3, 4], &[(0, &[1, 2, 3, 4])]);
    }

    #[test]
    fn split_extended_user_kind() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[START_3_UK255[0], START_3_UK255[1], 0xAA], &[]);
        feed(
            &mut rx,
            &[END_2_UK255[0], END_2_UK255[1], 0xBB, 0xCC],
            &[(255, &[0xAA, 0xBB, 0xCC])],
        );
    }

    #[test]
    fn lost_start_continue_skips_frame() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[CONT_4, 1, 2, 3], &[]);
        feed(&mut rx, &[END_1, 4], &[]);
        // link recovers afterwards
        feed(&mut rx, &[FULL_0], &[(0, &[])]);
    }

    #[test]
    fn lost_start_end_skips_only_that_message() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        // Start frame lost, End arrives with other messages after it in the same frame
        feed(
            &mut rx,
            &[END_2, 3, 4, FULL_0, FULL_4, 5, 6, 7, 8, START_4, 1, 2],
            &[(0, &[]), (0, &[5, 6, 7, 8])],
        );
        feed(&mut rx, &[END_2, 3, 4], &[(0, &[1, 2, 3, 4])]);
        // End with 4 remaining uses a 1 byte head
        feed(&mut rx, &[END_4, 1, 2, 3, 4, FULL_0], &[(0, &[])]);
    }

    #[test]
    fn lost_end_drops_partial_and_delivers_next() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[START_4, 1, 2, 3], &[]);
        // End frame lost, a Full one arrives instead
        feed(&mut rx, &[FULL_4, 5, 6, 7, 8], &[(0, &[5, 6, 7, 8])]);
        // Start after lost End is re-processed as well
        feed(&mut rx, &[START_4, 1, 2, 3], &[]);
        feed(&mut rx, &[START_4, 9, 8, 7], &[]);
        feed(&mut rx, &[END_1, 6], &[(0, &[9, 8, 7, 6])]);
    }

    #[test]
    fn lost_middle_frame_detected_by_remaining_length() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        // Continue frame lost: End says 1 remaining, but 4 are expected
        feed(&mut rx, &[START_7, 1, 2, 3], &[]);
        feed(&mut rx, &[END_1, 7, FULL_0], &[(0, &[])]);
        assert_eq!(rx.free(), 16);

        // Continue frame lost: next Continue says 2 remaining, 4 expected (skips the whole frame)
        feed(&mut rx, &[START_7, 1, 2, 3], &[]);
        feed(&mut rx, &[CONT_2, 5], &[]);
        assert_eq!(rx.free(), 16);
        feed(&mut rx, &[END_1, 6, FULL_0], &[(0, &[])]);

        // Start frame of another message lost and Continue/End of the first one lost:
        // End with mismatched length is skipped, frame continues
        feed(&mut rx, &[START_7, 1, 2, 3], &[]);
        feed(
            &mut rx,
            &[END_2, 9, 9, FULL_4, 5, 6, 7, 8],
            &[(0, &[5, 6, 7, 8])],
        );
    }

    #[test]
    fn user_kind_mismatch_drops_message() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[START_7, 1, 2, 3], &[]);
        feed(&mut rx, &[CONT_4_UK1, 4, 5, 6], &[]);
        // End of the dropped message is skipped, but the Full after it is delivered
        feed(&mut rx, &[END_1, 7, FULL_0], &[(0, &[])]);
    }

    #[test]
    fn inconsistent_split_skips_frame() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        // Start with all bytes present (should have been Full)
        feed(&mut rx, &[START_4, 1, 2, 3, 4, 5], &[]);
        // Start with no payload
        feed(&mut rx, &[START_4], &[]);
        // Continue that would complete the message
        feed(&mut rx, &[START_4, 1, 2], &[]);
        feed(&mut rx, &[CONT_2, 3, 4], &[]);
        feed(&mut rx, &[END_1, 4], &[]);
        assert_eq!(rx.free(), 16);
    }

    // this is for potential stream implementation, can't happen on framed
    #[test]
    fn partial_end_head_while_assembling_waits_for_more_data() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[START_3_UK255[0], START_3_UK255[1], 0xAA], &[]);
        assert_eq!(rx.free(), 15);
        // extended user kind End head cut in two: first byte is kept after assembled bytes
        feed(&mut rx, &[END_2_UK255[0]], &[]);
        assert_eq!(rx.free(), 14);
        feed(
            &mut rx,
            &[END_2_UK255[1], 0xBB, 0xCC],
            &[(255, &[0xAA, 0xBB, 0xCC])],
        );
        assert_eq!(rx.free(), 16);
    }

    #[test]
    fn partial_full_waits_for_more_data() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        // payload split across chunks
        feed(&mut rx, &[FULL_0, FULL_4, 1, 2], &[(0, &[])]);
        assert_eq!(rx.free(), 13); // incomplete message compacted to the start
        feed(&mut rx, &[3, 4, FULL_0], &[(0, &[1, 2, 3, 4]), (0, &[])]);
        assert_eq!(rx.free(), 16);

        // head split across chunks (extended user kind, 2 byte head)
        feed(&mut rx, &[FULL_0_UK255[0]], &[]);
        feed(&mut rx, &[FULL_0_UK255[1]], &[(255, &[])]);

        // byte by byte
        for b in [FULL_4, 1, 2, 3] {
            feed(&mut rx, &[b], &[]);
        }
        feed(&mut rx, &[4], &[(0, &[1, 2, 3, 4])]);
        assert_eq!(rx.free(), 16);
    }

    #[test]
    fn partial_end_drops_message_and_skips_frame() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        // End must fit into one frame, otherwise Continue must have been used
        feed(&mut rx, &[START_7, 1, 2, 3], &[]);
        feed(&mut rx, &[END_4, 4, 5], &[]);
        assert_eq!(rx.free(), 16);
        feed(&mut rx, &[FULL_0], &[(0, &[])]);
    }

    #[test]
    fn full_that_can_never_fit_is_skipped() {
        let mut buf = [0u8; 8];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[FULL_11[0], FULL_11[1], 1, 2], &[]);
        assert_eq!(rx.free(), 8);
        feed(&mut rx, &[FULL_0], &[(0, &[])]);
    }

    #[test]
    fn message_too_big_for_buffer() {
        let mut buf = [0u8; 8];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[START_11[0], START_11[1], 1, 2], &[]);
        // End with 9 remaining is skipped as well (lost Start, doesn't fit into the frame)
        feed(&mut rx, &[END_9[0], END_9[1], 3], &[]);
        assert_eq!(rx.free(), 8);
        feed(&mut rx, &[FULL_0], &[(0, &[])]);
    }

    #[test]
    fn stage_errors() {
        let mut buf = [0u8; 8];
        let mut rx = TestRx::new(&mut buf);
        assert_eq!(rx.stage(&[0u8; 9]), Err(()));
        rx.stage(&[0u8; 8]).unwrap();
        assert_eq!(rx.free(), 0);
        assert_eq!(rx.stage(&[FULL_0]), Err(()));
        for _ in 0..8 {
            rx.reassemble();
            assert_eq!(rx.message(), Some((0, &[][..])));
        }
        rx.reassemble();
        assert_eq!(rx.message(), None);
        // several Full messages can be staged before reassembling
        rx.stage(&[FULL_0, FULL_0]).unwrap();
        rx.stage(&[FULL_4, 1, 2, 3, 4]).unwrap();
        for _ in 0..2 {
            rx.reassemble();
            assert_eq!(rx.message(), Some((0, &[][..])));
        }
        rx.reassemble();
        assert_eq!(rx.message(), Some((0, &[1, 2, 3, 4][..])));
        rx.reassemble();
        assert_eq!(rx.message(), None);
        assert_eq!(rx.free(), 8);
    }

    #[test]
    fn stage_in_place() {
        let mut buf = [0u8; 8];
        let mut rx = TestRx::new(&mut buf);
        let staging = rx.staging_buf();
        assert_eq!(staging.len(), 8);
        staging[..5].copy_from_slice(&[FULL_4, 1, 2, 3, 4]);
        assert_eq!(rx.commit_staged(9), Err(()));
        rx.commit_staged(5).unwrap();
        assert_eq!(rx.free(), 3);
        // uncommitted bytes are not seen
        rx.staging_buf()[0] = FULL_0;
        rx.reassemble();
        assert_eq!(rx.message(), Some((0, &[1, 2, 3, 4][..])));
        rx.reassemble();
        assert_eq!(rx.message(), None);
        assert_eq!(rx.free(), 8);
    }

    #[test]
    fn free_accounts_for_assembled_bytes() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        feed(&mut rx, &[START_7, 1, 2, 3], &[]);
        assert_eq!(rx.free(), 13);
        feed(&mut rx, &[CONT_4, 4, 5, 6], &[]);
        assert_eq!(rx.free(), 10);
        feed(&mut rx, &[END_1, 7], &[(0, &[1, 2, 3, 4, 5, 6, 7])]);
        assert_eq!(rx.free(), 16);
    }

    #[test]
    fn bad_head_skips_frame() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        // 0b1111 length prefix is not a valid form, rest of the frame is skipped
        feed(&mut rx, &[FULL_BAD_LEN, 1, 2, FULL_0], &[]);
        assert_eq!(rx.free(), 16);
        feed(&mut rx, &[FULL_0], &[(0, &[])]);
    }

    #[test]
    fn lost_start_partial_end_skips_frame() {
        let mut buf = [0u8; 16];
        let mut rx = TestRx::new(&mut buf);
        // Start frame lost and End doesn't fit into the frame: skip it
        feed(&mut rx, &[END_4, 1, 2], &[]);
        assert_eq!(rx.free(), 16);
        feed(&mut rx, &[FULL_0], &[(0, &[])]);
    }

    // 1 ^ 2 ^ 3 ^ 4
    const XOR_1234: u8 = 4;
    const TAIL: u8 = 0xEE;

    #[test]
    fn checksum_and_tail_round_trip() {
        let mut buf = [0u8; 16];
        let mut rx = CheckedRx::new(&mut buf);
        feed_checked(
            &mut rx,
            &[FULL_4, 1, 2, 3, 4, XOR_1234, TAIL, FULL_0, 0, TAIL],
            &[(0, &[1, 2, 3, 4]), (0, &[])],
        );
        feed_checked(&mut rx, &[START_4, 1, 2, 3], &[]);
        feed_checked(
            &mut rx,
            &[END_1, 4, XOR_1234, TAIL, FULL_0, 0, TAIL],
            &[(0, &[1, 2, 3, 4]), (0, &[])],
        );
        assert_eq!(rx.free(), 16);
    }

    #[test]
    fn full_checksum_mismatch_skips_only_that_message() {
        let mut buf = [0u8; 16];
        let mut rx = CheckedRx::new(&mut buf);
        // wrong checksum: frame itself is fine (protected by the medium), so just skip the message
        feed_checked(
            &mut rx,
            &[FULL_4, 1, 2, 3, 4, 0x00, TAIL, FULL_0, 0, TAIL],
            &[(0, &[])],
        );
        assert_eq!(rx.free(), 16);
    }

    #[test]
    fn full_bad_tail_skips_frame() {
        let mut buf = [0u8; 16];
        let mut rx = CheckedRx::new(&mut buf);
        // bad tail means the frame can't be trusted, rest of it is skipped
        feed_checked(
            &mut rx,
            &[FULL_4, 1, 2, 3, 4, XOR_1234, 0x00, FULL_0, 0, TAIL],
            &[],
        );
        assert_eq!(rx.free(), 16);
        // link recovers afterwards
        feed_checked(&mut rx, &[FULL_0, 0, TAIL], &[(0, &[])]);
    }

    #[test]
    fn partial_full_with_checksum_and_tail_waits_for_more_data() {
        let mut buf = [0u8; 16];
        let mut rx = CheckedRx::new(&mut buf);
        // payload present, but checksum and tail not yet
        feed_checked(&mut rx, &[FULL_4, 1, 2, 3, 4], &[]);
        assert_eq!(rx.free(), 11);
        feed_checked(&mut rx, &[XOR_1234], &[]);
        feed_checked(
            &mut rx,
            &[TAIL, FULL_0, 0, TAIL],
            &[(0, &[1, 2, 3, 4]), (0, &[])],
        );
        assert_eq!(rx.free(), 16);
    }

    #[test]
    fn end_checksum_mismatch_drops_message_and_skips_only_it() {
        let mut buf = [0u8; 16];
        let mut rx = CheckedRx::new(&mut buf);
        // wrong checksum: a frame of this message was lost or reordered, drop it,
        // but the Full after it in the same frame is still delivered
        feed_checked(&mut rx, &[START_4, 1, 2, 3], &[]);
        feed_checked(
            &mut rx,
            &[END_1, 4, 0x00, TAIL, FULL_0, 0, TAIL],
            &[(0, &[])],
        );
        // assembled bytes are dropped as well
        assert_eq!(rx.free(), 16);
    }

    #[test]
    fn end_bad_tail_drops_message_and_skips_frame() {
        let mut buf = [0u8; 16];
        let mut rx = CheckedRx::new(&mut buf);
        feed_checked(&mut rx, &[START_4, 1, 2, 3], &[]);
        feed_checked(&mut rx, &[END_1, 4, XOR_1234, 0x00, FULL_0, 0, TAIL], &[]);
        assert_eq!(rx.free(), 16);
        // link recovers afterwards
        feed_checked(&mut rx, &[FULL_0, 0, TAIL], &[(0, &[])]);
    }

    #[test]
    fn end_without_checksum_and_tail_drops_message_and_skips_frame() {
        let mut buf = [0u8; 16];
        let mut rx = CheckedRx::new(&mut buf);
        feed_checked(&mut rx, &[START_4, 1, 2, 3], &[]);
        // payload present, but checksum and tail not: End must fit into one frame
        feed_checked(&mut rx, &[END_1, 4], &[]);
        assert_eq!(rx.free(), 16);
        feed_checked(&mut rx, &[FULL_0, 0, TAIL], &[(0, &[])]);
    }

    #[test]
    fn tx_rx_round_trip() {
        let messages: [(u8, &[u8]); 6] = [
            (0, &[]),
            (1, &[0xAA, 0xBB, 0xCC, 0xDD]),
            (255, &[1, 2, 3]),
            (2, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]),
            (0, &[0x55]),
            (3, &[9, 8, 7, 6, 5]),
        ];

        let mut tx_buf = [0u8; 6];
        let mut tx = TestTx::new(&mut tx_buf);
        let mut rx_buf = [0u8; 32];
        let mut rx = TestRx::new(&mut rx_buf);

        let mut received = 0;
        for (user_kind, message) in messages {
            loop {
                let done = tx.write(user_kind, message).unwrap();
                let len = tx.flush();
                rx.stage(&tx.buf()[..len]).unwrap();
                loop {
                    rx.reassemble();
                    let Some((k, m)) = rx.message() else { break };
                    assert_eq!((k, m), messages[received]);
                    received += 1;
                }
                if done {
                    break;
                }
            }
        }
        assert_eq!(received, messages.len());
    }
}
