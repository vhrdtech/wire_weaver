# ww_framer changelog

## Unreleased

### Documentation

- A README, crate-level docs, and a comment on every cargo feature.

### Fixes

- CAN FD: a split message is no longer lost when its rest fits a frame but its CRC-16 doesn't (TR-34).
- `FramedRx` without a prefix: a whole message no longer evicts a split one when every slot is taken (TR-35).
- `TxOwned` and `FramedRxOwned` start at 4 KiB at most, grow with the bytes they take, and shrink again (CLT-109).

### Features

- `uart`: `Encoder` and `Decoder` carry frames over a serial line, COBS and CRC-32, in step again after noise (TR-7).
- `can::CanFdHead`: in-band heads on CAN FD, several messages per frame, zero padding to the DLC length (TR-34).
- `Head::FRAME_LENS`: `Tx` pads frames to a medium's lengths with zero bytes; `pieces` ends at the padding (TR-34).

### Breaking

- `RdError` gains `Padding`, a zero byte where a padded frame's next head would start (TR-34).
- `FrameReader` gains `abort`, for a medium adapter that sees a lost frame (TR-6).
- `Head` gains `type OutOfBand`; `write` returns it, `read` takes it and returns a `HeadLen` (TR-27).
- `FrameWriter` gains `flush_frame` and `FrameReader` `commit_staged_with`; `FramedRxState` and `TxState` take the out-of-band type (TR-27).
- A sender key needs no `Default`: `FrameReader::commit_staged` is gone, `FramedRxState::current_key` returns an `Option` (TR-28).
- `FrameWriter` gains `frame_ctx` and `continue_at`, `FrameReader` gains `restart`; implementations add them (TR-28).
- `FrameReader` gains `type Key`, `commit_staged_keyed`, `keyed_message` and `slot_stats`; implementations add them (TR-26).
- `FramedRx::new` is one-slot only; `FramedRxState` takes the key and slot count; `PrefixState` is gone (TR-26).
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- The `CrcChecksum` algorithms take their CRC from `ww_crc`'s statics; `crc_of` and `CrcWidth::checksum2` take a `&ww_crc::Crc<W>`. Without `std` they compute bit by bit: turn on `ww_crc/table-256` for the 1 KiB table they had (TR-31).
- A checksum now covers the frame prefix and the head of its piece (the `Full`, or the `End` of a split message) besides the message, so that a flipped bit in a user kind or a length fails it too (found by the `framer-lossy` fuzz target: a corrupted user kind was delivered under the wrong kind). `Checksum::write` / `read` take a `header: &[u8]` before the message; implementations add the parameter (and may hash it). Wire change: `CrcChecksum` values differ from before for the same message (TR-15).
- `CrcAlgorithm` is a function now, `fn checksum(header, message) -> Width`, instead of a `const CRC: crc::Crc<Width>`, so a CRC can come from elsewhere (a hardware unit, `ww_block::crc32_update`); `crc::crc_of(&CRC, header, message)` keeps a `crc` crate algorithm a few lines. `CrcWidth::checksum` is replaced by `checksum2` (TR-15).
- `pieces::verify_split` takes the End's frame prefix and head: `verify_split::<C>(prefix, end_head, message, trailer)`; `PieceErrorKind::TooShort` is new (TR-15).
- `FramedRx::stage` / `commit_staged` (and `FramedRxOwned::stage`) return `Result<FrameReport, ()>` instead of `Result<(), ()>`: callers that only used `?`, `unwrap` or `is_err` don't change (TR-15).
- `FramePrefix::Rx` must be `Send`; in return `Tx`, `FramedRx`, `TxOwned`, `FramedRxOwned`, `Pieces` and `CrcChecksum` are `Send` and `Sync` whatever their head, checksum, tail and prefix types are (they only mark them), so a framer generic over a configuration moves between threads (TR-15).

### Features

- `CanHead`: kind bits out of band in the CAN identifier, length from the DLC, one message per frame (TR-27).
- `Tx::flush_frame`, `FramedRx::stage_with` / `commit_staged_with` and `pieces_out_of_band` carry a frame's out-of-band head bits (TR-27).

### Performance

- `U2Head` writes and reads whole bytes at a byte boundary (every head at the start of a frame or after a message) instead of going through the bit writer and reader, which took ~15% of the CPU per USB packet on a Cortex-M0+; same bytes on the wire (TR-12).

### Features

- `FramedRx::restart(key)` drops one sender's partial message when it starts a new session (TR-28).
- `FramedRx` / `FramedRxOwned` reassemble per sender: key `K`, `N` slots, `with_slots`, `stage_keyed`, `abort`, `SlotStats` (TR-26).
- `PrefixStats::add` sums the counters of two receivers (TR-26).
- `traits::FrameWriter` / `FrameReader`: what a sender or receiver needs of a framer, implemented by `Tx` / `TxOwned` and `FramedRx` / `FramedRxOwned`; `FramedRxOwned::staging_buf` / `commit_staged` receive in place (SRV-69).
- `GENERATION` is the line of the crate's wire version, declared in its `Cargo.toml` as `[package.metadata.wire_weaver] wire = "w1.0"` (EVO-71), still 1: a frame layout break bumps the line (`w2.0`) and the hello says 2.
- `ww_framer::GENERATION` (EVO-23): the frame layout's generation, sent in the link setup hello; it counts only breaks of the bytes a framer writes.
- Taking over a framer mid-stream (CLT-44): `Tx::continue_at(frame)` / `TxOwned::continue_at` go on with another sender's frame counter, `FramedRx::carry()` / `FramedRxOwned::carry()` give what a receiver holds between frames (`Carry`: the split message assembled so far, staged bytes, the frame expected next) and `continue_from(&carry)` takes it into another one, so a counting prefix sees no gap and a message split across the takeover comes out whole. `FramePrefix::expected` / `continue_at`, with defaults (nothing to carry) for prefixes without a counter.
- Frame prefix (TR-15): `prefix::FramePrefix`, a fourth generic parameter of `Tx`, `FramedRx`, `TxOwned`, `FramedRxOwned` and `Pieces` (default `NopPrefix`, nothing, as before). `Tx` writes it once at the start of every frame from a `u32` frame counter and a session epoch (`Tx::new_session()`, `frame_ctx()`), `FramedRx` checks it when a frame is staged and reports a `FrameReport` per frame. `SeqPrefix` is one byte (4-bit counter, 2-bit epoch, 2 spare bits): its `SeqRx` rebuilds the full counter and tells in-order frames from gaps, duplicates (bitmap of the last 16 frames), late and stale-epoch ones, which are dropped, and from a new session; a gap or a new session drops a split message in progress. `FramedRx::resync()`, `prefix_stats()` (`PrefixStats`), `pieces_with_prefix()`. With `NopPrefix` nothing is added to `Tx` or `FramedRx` but the 5-byte counter and epoch in `Tx`.
- `defmt` feature: `defmt::Format` for the prefix types.
- Fuzz target `framer-lossy` (`just fuzz-framer-lossy`): `SeqPrefix` and a CRC-32 on every message over a channel that loses, duplicates, delays and corrupts frames, with new sessions; delivered messages must be sent ones, in order unless a frame was corrupted.
- `pieces::<H, C, T>(frame)` (`Pieces`, `Piece`, `PieceError`, `verify_split`): walks one frame into its pieces (kind, user kind, length field, head, payload and trailer ranges, Full checksum and tail checked) without reassembling, for the link tap's decoder (TR-14). `FramedRx` reads heads and piece extents with the same code, so the two can't drift; on a Cortex-M3 at `opt-level = 3` receiving 59 USB packets of 60 messages takes 1.1% fewer instructions (75202 vs 76039, `examples_mcu/mcu_qemu` `qemu-framer-rx`), a G0 USB firmware at `opt-level = "z"` is 24 B larger.
- `Tx::write_full()` / `TxOwned::write_full()`: write a message only if it fits fully into the current frame, never splitting it, for stream media where frame boundaries are not preserved.
- `Head::MAX_HEAD_SIZE` (longest serialized head), `MIN_FRAME_SIZE` is now derived from it by default.
- First version: packs many small messages into one frame and splits big messages across frames, used by the USB and UDP transports. Versioned together with the other `wire_weaver_*` crates (0.5.0).

### Documentation

- `ww_framer.md`: frame prefix section, what a checksum covers; `ww_framer_wire.md`: prefix bytes, the UDP configuration's bytes with a CRC-32 on every message, CRC values updated for the covered head.
- Docs: product names written WireWeaver and ShrinkWrap in prose.
