# ww_stream changelog

## Unreleased

### Fixes

- Observed values of an update the link did not take go with the next one, counted as missed only when late (SRV-118).
- `ObserveTable::next_wake` pauses 10 ms to 1 s after refused updates, instead of returning now (SRV-118).
- `Window::poll_query` repeats a `Query` once per interval until the host is heard, also with nothing in flight (SRV-118).

### Features

- `Selecting::limit_event_len` and `Round::refused`: a value too long for the link is dropped, alone (SRV-118).
- `ElementTable::next_wake` and `end_refused`: pause before a refused end of an element is told again (SRV-118).
- `ObserveTable::link_up`: a host is back, no more pause (SRV-118).
- `rx::Receiver::poll_at`: when `poll` next has something to send, for a loop that sleeps (CLT-127).

### Changed

- `Outbox::push_rows_from` never counts a batch before writing it: 2.9 to 7.7 KB less flash, same bytes (API-52).
- A sampled value that doesn't serialize may cost older batches in a full outbox; all count as missed (API-52).
- A batch with an opaque `#[wire(W)]` column that doesn't fit is split on firmware, no longer lost whole (API-52).
- A `static` of `batch::RowCells` starts as zeros: it is in `.bss` and takes no flash (API-50).
- `SinkTx` keeps its items in a `SinkStore`, `VecStore` by default, and needs no allocator otherwise (CLT-129).
- `ItemCodec::compress` leaves its history as it was on an error; a retry with a longer buffer restarts nothing (SRV-107).

### Miscellaneous Tasks

- `Run` and `rx::Cause` live in `wire_weaver::stream`; re-exported here, paths unchanged (CLT-77).

### Documentation

- A README, crate-level docs, a comment on the `std` feature, and a fixed broken doc link in `RamRingError`'s docs.

### Breaking

- `LevelRow::encode_column` and `Scratch::encode_column` take `buf: &mut [u8]`; counting without a buffer is gone (API-52).
- `Outbox::push_rows_from` fails with `OutboxPushError`: the error, and what the call dropped before it (API-52).
- `observe::select` returns a caller-driven `Selecting`; `observe::write` becomes `WritePass` and `end_pass` (SRV-83).
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- `LogStore` and `PersistentRamRing` take their CRC-32C from `ww_crc`: bitwise without `std` unless the firmware turns on `ww_crc/table-256` (the 1 KiB table they had) or `table-slice16`; same bytes (TR-31).
- `codec` (EVO-73): the device compresses a `Compressed` stream unless the host asked for `raw`, no offer anymore. `CountedState::open_offered(session, codecs)` and `resume_offered(cursor, codecs)` become `open_session(session, raw)` and `resume_session(cursor, raw)` (not `open` / `resume`, which `Counted` has itself); `ItemCodec::answer(&self, offer)` becomes `ItemCodec::codec(&self) -> StreamCodec`, the codec as the device declares it.

### Features

- `window` module: a reliable sender's window, grant and Query timing, for a sender without a store (SRV-115).
- `batch::MaxAgeBounds`: the clamp of a host's max age ask, shared by `Batched` and served batched streams (CLT-89).
- `observe::ObserveTable::is_observed`: whether a property's slot observes in any mode (CLT-58).
- `totals::TotalsTx` and `TotalsRx` (API-70): both ends of a running-totals sink, `no_std`, with stats on merged and lost changes.
- `observe::ElementTable<S, D>` (API-63): the observe table of one element of a trait level under resource arrays, with its index chain and `ElementState` (`Free`, `Observed`, `Ended`); `new` / `init_all` in place, `settle`, `release`, `budget`. `observe::element_for` takes the table observing an element or a free one, `mark_element_changed` marks a property of one element, `end_elements` ends the elements under a removed one, `observe::Element` reaches a table of any size by its number.
- `codec::Compressed::init(slot, codec)`: sets a compressed counted stream up in place, its codec through `codec` (`|c| ww_lz4::Encoder::init(c, keep)`), so the codec's buffers take RAM only instead of an initializer in flash as with `ConstStaticCell::new(Compressed::new(..))`.
- `codec` (API-55): compressed counted streams. `codec::CountedState` is what generated code needs of a counted stream's state (`Counted` implements it, without a codec); `codec::Compressed<C>` wraps a `Counted` with an `codec::ItemCodec`, takes the codec out of the host's `StreamCodecs` offer at open and resume, and marks `HeadExt::codec_restart` at open, resume, after an unsent event and every `restart_every` bytes (`DEFAULT_RESTART_EVERY`, 32 KiB). Feature `lz4`: `ItemCodec` for `ww_lz4::Encoder`.
- `SinkTx::resending()`: items are waiting to be sent again.
- `sink` (API-34): credit sinks on the stream protocol. `sink::SinkCredit` (device, the receiver; `const fn new` / `sized_for` / `try_sized_for` as before) and `sink::SinkTx` (host, the sender, behind the new `alloc` feature, which `std` turns on) with the streams' messages: `Ack { have, grant }` and `ResendFrom { from, grant }` from the device, `Query { sent }` from the host. Positions count units the host names per item (1 by default, the payload's bytes for a byte sink), grants count bytes; positions go on the wire modulo `sink::POS_MODULUS` (2^28) as before, and the host keeps at most `sink::MAX_WINDOW` bytes and units in flight. The host names the session: `SinkCredit::open(cursor)` keeps the session it is in (a reconnect, a restarted host, a late duplicate open) and starts any other at 0; a write or query without a session is answered with a `Close` once, so the host opens again (`SinkTx::resume`), and a device that lost the session is reported (`SinkOpenError::SessionLost`). `SinkCredit::status()` for a read on the sink. The device tells its buffer in `StreamOpened::capacity` (`SinkTx::opened(&opened, capacity, now)`), since a resumed host's first grant is the buffer minus what the device still holds. A `Close` keeps the session on the device: a late duplicate `Close` (UDP) costs the host a reopen of the same session, not the session. Tested with a seeded simulation (`tests/sink_sim.rs`, more seeds with `SIM_SEEDS`): loss, duplicates and reordering of every message, opens and closes included, reconnects, host restarts from a saved cursor, device reboots, sessions far past 4 Gi units.
- `wake::Wake` (SRV-25): a wake for the server task that any task or interrupt raises (`wake()`, a store and a lock-free waker take) and the server task selects on (`wait().await`, cancel-safe; `take()` for a loop that doesn't await). The task registers before it takes the flag, so a wake between its last look and its sleep is never lost. `const fn new`, for a `static`. New dependency `atomic-waker` (no_std, its `portable-atomic` feature for `thumbv6m`).
- `wake::Signal<W>` (SRV-25): a `Wake` with `32 * W` changed bits, `mark(i)` sets one and wakes, `take(w)` takes a word; the generated `ObserveSignal` is one.
- `observe::ObserveTable::next_wake(now, batch_waiting)` (SRV-25): when the level next has something to do (the periodic grid, `last + min` of a changed property, `last + max` of a beat, at once for one just observed, left out or whose batch waits), no earlier than its bucket has the bytes it waits for; `None` while nothing comes due without a change. The table remembers what a held update needed (`Selection` held, set at `commit`) and `ObserveTable::hold(bytes)` / `Plan::missed_need` what a missed count going alone waits for, so a level short of budget wakes when the bucket has the bytes, not at every poll. Polling only at these times sends the same updates at the same times as polling every microsecond.
- `observe::select` returns `observe::Selected` (SRV-25): `Round` to send, `Nothing`, or `Hold(bytes)` when only a missed count is due and waits for budget, for `ObserveTable::hold` (`Selected::into_round` for the old `Option`).
- Batches say when the event loop next has to look at them (SRV-25): `batch::Consumer::next_wake` / `Batcher::next_wake` (now for a batch sealed or started since the last poll, the filling batch's age, `None` while empty or while the sealed batch waits for room) and `batch::Staged::next_wake` for a cells level. `RowWriter::with_wake(&Wake)`: the writer wakes the server task when it commits the row the last poll waits for (a batch's first row, which starts its age, or the one that fills it), one load and a fence per commit; `CellsSource::wake_after(rows)`, set by `Staged` after each poll.
- One observe loop for every level (SRV-24): the algorithm of a server's `poll_properties` lives in `observe`, sync and the same code for every level: `plan_level` (a `plan` that sees the level's oldest batch of samples), `select` (overhead, the missed count alone, the choice within the budget and the buffer, the batch offered whole; sizes from a `&mut dyn FnMut(k, scratch)`), `write` (the chosen values in slot order through a `&mut dyn FnMut(k, column, wr)`, `t` as before) and `ser_update` (the `PropertyUpdate` event), with `Round` (`needs_value`, `has_batch`, `batch_dropped`, `selection`), `Update`, `BatchOffer`, `Present`, `UpdateWriter` and `Plan::is_due`. What a level still does itself is read its values (awaiting async getters) and send. Donguru (on top of SRV-21 `handler_model` and SRV-23): text 377,592 → 371,696 B at `opt-level = 3` (−5.8 KiB), 257,436 → 252,292 B at `z` (−5.0 KiB). LLVM now inlines the smaller poll into the firmware's server task: the deepest stack through `poll_properties` is 2188 instead of 2480 B at `opt-level = 3` and 2020 instead of 2432 B at `z`, while the server task's own frame, on its other paths too, grows by 368 / 296 B.
- One observe table code for every level (SRV-23): `observe::ObserveTable<S: ?Sized = [Slot]>` holds its slots last, a level keeps an `ObserveTable<[Slot; N]>` as before and the methods are implemented once on `ObserveTable<[Slot]>`, reached through `Deref`; `ObserveTable::<[Slot; 0]>` temporaries are gone, a level without observable properties answers through `observe::refuse_all`. `apply` checks duplicates with a mark in the slots instead of arrays per `N`, `plan_with` takes `&dyn Fn` for the waiting batches. The 64-bit arithmetic of the token bucket and the clock is now in one place (one `__aeabi_ldivmod` per active level and poll, the rest multiplies), so it costs no flash per level; a 32-bit form would need a coarser clock or a lossy bucket scale and is left as it is. Donguru (9 levels, 17 observable properties, Cortex-M0+): text 405,544 → 391,896 B at `opt-level = 3` (−13.3 KiB), 287,652 → 278,060 B at `z` (−9.4 KiB); the stack frame of its `poll_properties` 924 → 916 B at `opt-level = 3`, 1268 → 1204 B at `z` (`plan_with`, now a call of its own, takes 96 B / 88 B).
- A cheaper observe poll (API-52), the same bytes on the wire. `Outbox::push_rows_from` writes a level batch whose worst case doesn't fit the free room straight into it and measures it only when it didn't fit, and the measuring counts each column from the store (`Scratch::encode_column` through `series::count_store_series`) instead of rebuilding its items into the scratch: the poll that encodes a 32-row batch of the 21-property FOC level takes 105 k instead of 207 k instructions on a Cortex-M4F at `opt-level = 3` (158 k instead of 435 k at `z`). `Outbox::len` is a count kept and `Outbox::oldest` an offset kept (they walked every entry), `Outbox::remove_oldest` walks its batch only, and `LevelBatch::column_after(k, &mut at)` looks columns up in the order they were encoded, going on from the last one. A cells level's `Staged::poll_cells` copies only the time and the observed columns from the ring (`LevelRowCells::copy_columns`, generated per level; the default copies every column): the poll of a level with 3 of 21 properties observed drains 16 rows in 4.4 k instead of 12.3 k instructions. A column observed while rows are staged is copied for them from the ring afterwards (`CellsSource::reread_columns`, under the same seqlock check), so it is in their batch as on the default path; when the writer wrote over them meanwhile, they are sealed early without it (`Cause::Flush`) and the next batch has it. `Staged::held_columns`, `RowsSource::held_columns`.
- `observe::ObserveTable::init(slot)` and `batch::Outbox::init(slot)` build in place, for an `ObserveState` built in a `static`.
- `batch::Batcher::init(slot, policy)` / `init_rows(slot, policy)` and `batch::Staged::init(slot, policy)` build in place, in a `static`'s `MaybeUninit` (a `StaticCell`'s `uninit()`): the stores are written where they stay, never on the stack. `new` / `new_rows` go through them and copy the result out once.
- Observe cells (API-50): `batch::RowCells<Row, R>` (`const fn new`, for a `static`), a level's rows as a ring
  of atomics written in place by one `RowWriter` (a context with the values: a control loop, an interrupt) and read
  by one `CellsReader` (`R` erased, `&dyn CellsSource`, or an `Arc` on `std`); `RowWriter::commit(t)` takes the row
  on the level's grid as `<Level>Sampler::sample` does and publishes it between two release fences, no
  read-modify-write; the reader copies rows and drops those the writer lapped meanwhile (seqlock), counted as lost,
  never sent mixed. `batch::Staged`, one staging store fed from the ring (up to the limit the last poll set, as a
  sampler fills its batch) and sealed at `N` rows, the budget or the age, encoded by the same
  `Outbox::push_rows_from`, so a cells level sends the default path's bytes, also under a budget whose worst case
  allows fewer rows than a poll finds.
  `batch::LevelRowCells` (the time column's cells) for generated rows. Tests include a writer and a reader on two
  threads under miri (`just miri`, a CI job).

### Breaking

- Feature `streams` (SRV-60, on with `std` and `lz4`) holds `tx`, `rx`, `sink` and `codec` and the counted and reliable sides of `batch::Batched` (`poll_reliable`, `poll_counted`): they need `ww_client_server`'s `streams` wire messages, which a firmware with only plain streams and observed properties no longer carries. A firmware with counted or reliable streams or credit sinks turns it on (`ww_stream = { .., features = ["streams"] }`).
- Resource paths are `ww_client_server::ResourceIndex`es (STD-115), the same bytes: an `observe::ElementTable`'s chain (`chain()`, `element_for`, `mark_element_changed`, `end_elements`, the `Element` trait) and the `path` of `observe::batch_overhead` and the observe event writers.
- Follows `ww_client_server`'s typed numbers (STD-115): the wire types it builds and reads (observe periods, budgets, resource indices, byte grants, store sizes, clock epochs) are typed; its own API (`ObserveLimits`, `Batched::with_max_age`, `SinkCredit`, the stores) keeps its plain µs and byte counts, so a firmware's settings are unchanged. Code that matched `ObserveMode` or `StoreStatus` fields by hand renames them (`min`, `every`, `max`, `max_age`, `used`, `capacity`).

- `batch` re-exports `TimePoint` and `TimeStep` next to `Timed`, whose `t` is a time point now (`ww_si` STD-110, wire change EVO-51): a `Batched<_, Timed<T>, N>` holds `Timed<T, DeviceMicros<u32>>` items.
- `StreamSideband::ResendFrom` is `Resend` (API-34, `ww_client_server`): `tx::Reliable` and `rx::Receiver` take and send it under the new name, same fields.

- `observe::Selection::present` returns `observe::Present` instead of an `impl Iterator` (SRV-24).
- `observe::ObserveTable<const N: usize>` is `ObserveTable<S: ?Sized = [Slot]>` (SRV-23): a table of `N` slots is `ObserveTable<[Slot; N]>`, a function taking any table takes `&mut ObserveTable`. `LevelDesc<const N>` is `LevelDesc<'a>` with slices (`observable: &[..]`, `batched: &[..]`). `plan` / `plan_with` take the plan's storage (`&mut [Due]`, one per slot) and return `Plan<'a>`, `plan_with` takes the batch check as `&dyn Fn(usize) -> bool`; `Plan::selection` takes the selection's storage (`&mut [Mark]`) and returns `Selection<'m>`; `Plan::edf` returns an iterator; `granted` fills a slice; `batch_budget` has no `N`. Generated servers are updated with it; hand-written code passes `&mut [Due::EMPTY; N]` and `&mut [Mark::NONE; N]`.
- `batch::CellsSource::read_into` takes the value columns to copy (`columns: Columns`), the trait has `reread_columns`, and `batch::Read` has a `first` field (the row count of the first row copied) (API-52). Generated code is updated with it; a hand-written `CellsSource` adds the method, a caller passes the columns it encodes (`Columns::MAX` for all).

- `Outbox::push_rows_from` takes any `batch::RowsSource` (a `Consumer` as before, or a `Staged`): the policy is
  its associated type, so a caller naming `push_rows_from::<R, N, P, B>` names the source instead.

### Breaking

- `batch::Batcher<T, N, P = DefaultPolicy>`, `Producer`, `Consumer` and `Batched::new` take the codec policy as a
  type (SW-63): `batch::DefaultPolicy` is `CodecPolicy` on `std` and `series::DeltaPacked` on `no_std`, so a
  firmware links only the delta and packed codecs (`DEFAULT_POLICY` is a `DeltaPacked` there). `new(policy)` takes
  any `SeriesPolicy` (a `CodecPolicy` value still works, the type is then `Batcher<T, N, CodecPolicy>`);
  `BatchSource` has an associated `Policy`. Code naming `Batcher<T, N>` / `Batched<S, T, N>` with a `CodecPolicy`
  on `no_std` names the policy: `Batcher<T, N, CodecPolicy>` (or `Batcher::<T, N, _>::new(policy)`).
  `Outbox::push_from` takes a `Consumer` of any policy.

- Batched observe (API-39): `observe::LevelDesc` gets `batched: [bool; N]` and `ObserveLimits` gets
  `samples_max_age_us` and `samples_min_every_us` (struct literals need them; `ObserveLimits::DEFAULT` has 1 ms
  to 10 s and every sample). `ObserveTable` takes `ObserveMode::Samples` for batched slots (`ModeNotSupported` for
  others, max age clamped, `every_us` raised to `samples_min_every_us`: every sample is encoded, so this bounds
  the CPU a host can ask for), with
  `samples(k)`, `add_missed`, and `plan_with(now, limits, batch_waiting)`: a slot in `Samples` mode is due while
  its outbox holds a batch. New `observe::SampleGate` / `GateCursor` (which samples a sampler takes, one atomic
  load per sample, decimation on a wrapping µs grid), `batch_budget`, `batch_slot_len`.

- One time column per observe level (API-49): a level's samples are rows (`batch::LevelRow`: the time and every
  `+batched` value, generated per level) in one `Batcher::new_rows`, polled with `Consumer::poll_rows(now, age,
  budget, columns)` (the worst case of the time and the observed columns, `batch::Columns`) and encoded column by
  column (`Consumer::encode_rows`, `Scratch::encode_column`: the scratch holds the biggest column, not a row). The
  `Outbox` holds level batches: `push_rows_from(consumer, columns, slots, scratch)` encodes the time column and the
  observed columns as one unit, `oldest()` gives a `LevelBatch { rows, time, columns(), column(k) }`,
  `remove_oldest()`, `retain_columns(keep)` (a property no longer in `Samples` mode), `clear()`; `push_from`,
  `first_of`, `remove_first_of` and `remove_all_of` are gone, `Outbox::new` needs more than 12 bytes. Observe:
  `ObserveTable::apply` gives a level's `Samples` entries the finest `every_us` and shortest `max_age_us` among them
  (reported in the grant), `level_samples()`, `Selection::offer_batch` (a batch's slots all or none), `has_time()`,
  `is_dropped(k)`; `batch_budget` takes the observed column count and the whole outbox size.

- `batch::Batched<S, T, N, Src = Batcher<T, N>>` (API-41): the batcher may be a `Consumer` split off a batcher whose
  `Producer` runs elsewhere (`Batched::with_consumer`), so an interrupt can push while `poll_streams` encodes; it
  keeps the host's max age within bounds (`grant_max_age`, `max_age_us`, `with_max_age`, `DEFAULT_MAX_AGE_US`,
  `MIN_MAX_AGE_US`, `MAX_MAX_AGE_US`). New `batch::Plain` delivery state with `Consumer::poll_plain`, the
  `BatchSource` and `Push` traits (generated `<stream>_push` takes any `Push`), `batch::Timed` re-exported.

- `rx::Verdict::Accept` has a new field `skip` (API-47): the units at the start of the event the host already has
  (a resend or a resume from inside a multi-unit event); pass on only the units after them. Matches on it name the
  field or use `..`.
- `store::StreamStore::read(pos)` returns the event that holds `pos` (`head.pos <= pos < head.end()`), else the
  first one after it (API-47); before, a position inside an event read the next one. `RamRing`,
  `PersistentRamRing` and `LogStore` do so; a store of your own has to as well.
- `store::StoreState` has a new field `newest_end`: where the newest kept event ends (`next` goes past it when units
  were lost after it, or a recovery cut records off). Stores fill it in; code building a `StoreState` sets it.

### Fixes

- `store::persistent_ram` slot decode and `ww_defmt_logger` frame push no longer link `core::fmt` `Debug` of a `TryFromSliceError` / serialization error into firmware (`array::from_fn` and a `match`): 100 bytes of `.text` less in `examples_mcu/rp2` `usb_log` (thumbv8m, release).

- The observe sample gate reads the time with `Second::to_u32_wrapping_in(Prefix::Micro)` instead of `to_i128_in(..) as u32` (STD-43): no 128-bit arithmetic on the device, and `to_i128_in` is no longer there with number types up to 32 bits. Same results for integer times; a float time from 2^32 µs on is taken as having no grid point (the sample is taken).
- One property whose value can't be had when an update is written no longer loses the whole update (SRV-24): `observe::write` drops that slot (`Selection::drop_slot`, counted as missed) and writes the update again without it. A sized property is offered by its size bound without being read, so a getter answering `Unimplemented` (Donguru's `plug.cc`) made every update of its level go out empty with `missed` set: none of `plug.vbus`, `vbus_mode`, `data`, `orientation` ever reached a host. `write` takes `&mut Round` now. A batch column that can't be written still drops the update.
- `ObserveTable::is_active` reads a flag that `apply` and `reset` keep instead of walking the slots (SRV-25): the server task asks `ObserveState::next_wake` after every wake, which asked every level; on Donguru's Cortex-M0 that cost small USB requests 7 % (FW-40).
- `ObserveTable::next_wake` is `#[inline(never)]` (SRV-25): at opt-level 3 it was inlined into every level's arm of the generated `ObserveState::next_wake`, 5.5 KiB of it on Donguru (9 levels); now -4.2 KiB.
- A missed count always reaches the host (API-39): `observe::Plan::report_missed(desc, overhead)` says when an
  update with no properties should carry `missed` alone (nothing due, budget has room), so samples a sampler lost
  after its last batch are reported; periods a property fell behind, counted while planning, go with that same
  update instead of the next one.

- Partial overlap of multi-unit events (API-47): a `ResendFrom` or a resume from a position inside an event sends
  that event whole with its own position, without a `lost` (before, the units after the position in it were
  reported lost, or `next_event` underflowed); `rx::Receiver` accepts an event that holds its position with `skip`
  instead of dropping it as a duplicate, and an event partly inside a range the host had before a resume the same
  way. `Receiver::ack` may take a position inside an event.
- `tx::Reliable` no longer treats a `ResendFrom` as an acknowledgement: with `AckMode::Explicit` it freed store data
  the host had received but not confirmed, and a crash in between lost it. `rx::Receiver::poll` sends an `Ack`
  right before a `ResendFrom` when its position moved, so the store is freed as soon as before.
- `tx::Reliable` takes an `Ack` or `ResendFrom` up to the highest position it sent, not only up to where it goes on
  sending: a late `ResendFrom` (reordering link) moved that back below what the host had, and its next `Ack` was
  ignored as an overrun; a backfill run whose rest the store had dropped never ended.
- `tx::Reliable::ready` no longer reports the live run ready after it sent the newest event when the store's `next`
  is past that event (after a power-cut recovery of `PersistentRamRing` cut records off): every poll read the store
  for nothing until the next push. It looks at `StoreState::newest_end`.
- `tx::Reliable::next_event` frees the store up to the live run's acknowledged position when the backfill run ends
  there (the store dropped the rest of the backlog); before, that waited for another `Ack`.

### Features

- Batches are written straight from the store when they can be (SW-64): `batch::Scratch::encode_column` (a level's
  columns) and `Batcher::encode_into` call `series::write_store_series` first, and rebuild the items only when an
  enum tag changes in the rows (a ww_si prefix, a `NumericValue` type) or the batch doesn't fit. The same bytes;
  one FOC level batch of the motor demo takes half the instructions on a Cortex-M3 and a third of the cycles on an
  STM32H725.
- `batch` module (API-41), the device side of batched streams and observed properties, `no_std` and without an
  allocator:
    - `Batcher<T, N>`: two struct-of-arrays stores (`SeriesStore`) of `N` items (up to `MAX_BATCH`, 8191), shared
      by a `Producer` and a `Consumer` (`split()`) through one atomic word, no lock: the producer (a control loop,
      an interrupt, another core) pushes with a copy of the item and two atomic operations, never an encode or a
      wait (about 62 instructions per `Timed<Ampere>` on a Cortex-M3, 71 for the push that hands a full batch
      over); the consumer encodes a sealed store while the producer fills the other one, then gives it back. A
      batch is sealed at `N` items, when one more item could pass the event budget (a limit the consumer works out
      from the worst case and the last batch's bytes per item), or by the consumer at the host's maximum age or a
      smaller budget. When the spare isn't back the batch is lost, counted by the producer (`Seal::Lost`) and
      reported before the store's next batch (`Encoded::lost_before`, `Polled::lost`). `encode_into` writes the
      sealed batch once as a `Series<T>`, splitting it when it doesn't fit the room. Used from one task, the
      batcher's own methods are those of both halves. `Cause`, `Seal`, `Polled`, `Encoded`, `EncodeError`,
      `BatchStats`, `DEFAULT_BATCH` (32), `DEFAULT_POLICY` (`SMALLEST` with `std`, else `FIXED_DELTA_PACKED`).
      Targets without compare-exchange (`thumbv6m`) need `portable-atomic`'s `critical-section` (or
      `unsafe-assume-single-core`) feature in the firmware.
    - `Scratch<BYTES>` (`scratch_bytes::<T>(n)`): one buffer the items of a batch are rebuilt in while it is
      counted or encoded, shared by every batcher of a server (about 70 instructions per item over the encode).
    - `Outbox<BYTES>`: encoded batches of one trait level's observed properties, oldest first; `push_from` drops
      older entries to make room (counted as missed), `iter`, `first_of`, `remove_first_of`, `pop_oldest`.
    - `Batched<S, T, N>`: a stream with its batcher (`split()` gives the halves and the stream);
      `Consumer::poll_reliable` puts each batch into a `Reliable` store as one event (`units` = items, no head
      `t`, resends copy it), `Consumer::poll_counted` returns the head and bytes of a `Counted` event to send.
- `StreamStore::max_item_len()` (default: no limit), implemented by `RamRing`, `PersistentRamRing` and `LogStore`:
  the longest item a store takes in one event, the budget of a batched reliable stream.
- `StoreState::session` docs: sessions with bit 31 set are reserved for stores that start a stream by themselves
  (a logring boot that didn't recover positions); hosts and firmware keep it clear.
- `observe` module (SRV-18), the device side of observed properties for generated servers: `ObserveTable<N>` per
  trait level (`apply` validates an `ObserveRequest` in full before changing anything and clamps it to
  `ObserveLimits`, `granted`, `mark_changed`, `reset`), `plan` / `Selection` / `commit` for `poll_properties`
  (token bucket per level, earliest deadline first, missed sends counted), `LevelDesc`, `max_write_len`, `measure`,
  `event_overhead`. Properties have a reserved share of the link (`ObserveLimits::total_budget`), stored streams get
  what `poll_streams` is given.
- For generated code (API-31): `Counted::status()` / `Reliable::status()` (`StreamStatus`), `Reliable::on_host_sideband`
  (an `Ack` / `ResendFrom` where no clock is at hand, the time is taken at the next `poll_query`), `tx::PushItemError`,
  `Second` and `StreamStatus` re-exported.
- First version (API-30), the sans-IO, `no_std` core of counted and reliable streams
  (`docs/api/stream_reliability.md`):
    - `tx::Counted`: positions, `lost`, sessions, resume; `tx::Reliable<S: StreamStore>`: live and backfill runs,
      byte grant with an in-flight table, go-back-N on `ResendFrom`, `Query` when the host is silent, sessions,
      resume by cursor with the latest values first, store release on `Ack`.
    - `rx::Receiver`: in order per run, gaps by cause (`Device`, `Link`, `Store`), duplicates and late events,
      `ResendFrom` once per gap, `Ack` timing, `AckMode::{OnReceive, Explicit}`, cursors.
    - `store::StreamStore` trait (`StoredEvent`, `StoreState`, `PushError`, `FullPolicy`) and `RamRing<N>`, with
      drop newest or drop oldest when full.
    - `sched::Scheduler`: priority classes, live before backfill, round-robin, a byte budget per turn.
    - `counters::StreamCnt`, typed `cnt` instance counters behind the `cnt` feature, and `TxStats`.
- `store::LogStore` (SRV-15), behind the `log-store` feature: a power-cut safe log on a block device for reliable
  streams. Survives reboots and power cuts (at most the record being written is lost, counted in
  `Recovery::torn_records`), keeps session, positions, released position and `dropped_units`, starts a new clock
  epoch on each mount and marks the first event after it (`HeadExt::clock_epoch`); drop newest or drop oldest when
  full. Media through `store::log::LogMedium`: `SdMedium` on an `embedded-sdmmc` `BlockDevice` (feature `sdmmc`),
  `NorMedium` on an `embedded-storage-async` `NorFlash` (feature `nor-flash`), `SimMedium` (`SimSd`, `SimNor`) in
  RAM with power cuts for tests (with `std`).
- `store::PersistentRamRing` (SRV-16), behind the `persistent-ram` feature: a RAM ring in a `store::RamArea` placed
  in `.uninit` RAM that survives a soft reset (fault → `sys_reset`), so the logs before a crash reach the host. Two
  header slots and every record checked by CRC-32C at boot (`RamRecovery`), garbage after a power-on starts a new
  ring; keeps session, positions, released position and `dropped_units`, starts a new clock epoch per boot and marks
  the first event after it (`HeadExt::clock_epoch`). `RamArea::image()` / `load_image()` carry it over a simulated
  reset in tests.

### Fixes

- `observe` (SRV-18): a level short of budget and polled often sent one value per update, each with its own header,
  so it put more bytes on the link than one `StreamData` per value would (motor demo, EX-11: 8 values every ms in
  30 kB/s, `poll_properties` every 40 µs: 1432 updates/s of 1.4 values, 7280 missed/s). When not every due property
  fits the bucket and it isn't full, `Selection` now holds (`is_held()`): nothing goes out until they all fit or the
  bucket is full (same case: 666 updates/s of 8 values, 2.7 times the values in the same bytes). A property held
  back or left out is late, not missed: a periodic one counts once per whole period it falls behind, an on-change
  one once it waited its `min`; frequent polls no longer inflate `missed`.
- `observe`: `Plan::t()` is `Second { Micro, U32 }`, the device's microseconds as a wrapping `u32` as stream heads
  have them: the `PropertyUpdate` header is 10 bytes instead of 14 (4 without `t`).
- New feature `defmt`: `RamRingError` implements `defmt::Format` (SW-69, flash diet), so the default reliable
  stream store's error can be logged on target through it instead of `defmt::Debug2Format`, which formats through
  `core::fmt::Debug` and pulls `shrink_wrap::Error`'s variant-name machinery into flash. No wire format change.
