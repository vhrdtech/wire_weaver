---
level: nomicon
---

# Reader and writer code

Every serializer calls the bit reader and the bit writer of `shrink_wrap`. What the compiler inlines of them
is paid once per type, so a hint on a small function can move kilobytes. These are the measurements behind
those hints, taken when each change landed.

## SW-70: the bit helpers as hints

With SW-70 the private helpers of the bit writer and reader are `#[inline]` instead of `#[inline(always)]`, unless the firmware asks otherwise. Today it asks with the `fast-io` and `optimize-speed` features ([Hot paths at opt-level z](../serdes/code_size_hot_paths.md#hot-paths-at-opt-level-z)); at the time it was `--cfg shrink_wrap_hot`. Measured 3 Nov 2026 against the harness alone (commit `67c1dd91`, with the SW-70 change on top of it):

- The floor at `fw-z`: 26350 → 25610 B sync, 27174 → 26434 B async (−740 B). The `Series` codec in it went from 3796 to 3224 B.
- `fw-3` and every per-[[resource]] cell are unchanged.
- With `shrink_wrap_hot="inline"` the bytes are the same as before, with `"optimize"` (nightly) +208 B.
- Lists of plain numbers share one non-generic length-and-bytes path. These [[servers]] have no list; Portwright went from 157728 to 157640 B at `z` and from 229344 to 228452 B at `3`.

## SW-74: reader and writer plumbing

The [[serdes]] code of a firmware is mostly per type: a derived `des_shrink_wrap` or `ser_shrink_wrap`, a `read::<T>` or `write::<T>`, a `dispatch::des::<T>`, a `to_ww_bytes`. Whatever `BufReader` and `BufWriter` code they inline is paid once per type. `fw_budget --attribute ELF --sites PATTERN` (TEST-32) lists an inlined function's bytes by call site; on Portwright at wire_weaver 753d5f74 the largest pieces were:

| inlined | copies | bytes | why |
| --- | ---: | ---: | --- |
| `Option<Error>::take` in `latched()` | 239 | 1146 | stores `None` back also when there is no error |
| `?` on `Result<BufReader, _>` in `read::<T>` | 45 | 1084 | `split(size)?` copies the new reader out of its `Result` |
| `BufReader::new` | 65 | 1282 | 50 of them in `dispatch::des::<T>`, about 20 B of stores each |
| `BufWriter::new` | 41 | 900 | `to_ww_bytes`, stream and event writers |
| `?` on `Result<UnsizedBuilder, _>` in `write::<T>` | 67 | 720 | the three-word `Result` goes through memory |

What changed, as four steps on the same checkout paths (bytes of `text` + `data`; Portwright is `portwright` release, `thumbv6m`, `opt-level = "z"`; rePort is `usb_io_fw` release, `thumbv8m.main`, `opt-level = "s"`):

| step | Portwright | rePort |
| --- | ---: | ---: |
| before | 312260 | 408776 |
| `latched()` stores `None` only on the error path | +236 | −1040 |
| `read::<T>` of an `Unsized` value through one out-of-line `split_sized`, which writes the reader in place | −2340 | −3152 |
| `write::<T>` of an `Unsized` value through `begin_unsized` / `end_unsized`: the builder comes back in registers, a size slot that doesn't fit is reported at the end | −912 | −1864 |
| `BufReader::new` / `BufWriter::new` `#[inline(never)]` unless `fast-io` (then `shrink_wrap_hot="inline"`) | −968 | −304 |
| after | 308276 (−3984) | 402416 (−6360) |

The `latched()` change costs on the Cortex-M0+, where the store on the error path is not shared between call sites. It saves on the Cortex-M33. An out-of-line `latched()` was larger on both (Portwright +848 B, rePort +960 B), as the call costs more than its body. Portwright at `opt-level = 3` went from 472916 to 454740 B of text (−18176), most of it the size-prefixed read no longer inlined per type. With `--cfg shrink_wrap_hot="inline"` it went from 310472 to 307764 B; in that mode the new helpers are `#[inline]` hints, not forced.

This harness, the same commits (floor, one [[method]], bytes):

| thumbv6m | z, sync | z, async | 3, sync | 3, async |
| --- | ---: | ---: | ---: | ---: |
| before | 14338 | 15398 | 20186 | 21214 |
| after | 14262 | 15266 | 19850 | 20894 |

The per-[[resource]] cells moved by a few bytes either way, the mean of the four shared-type kinds by −2 to +5 B.

Instructions, Cortex-M3 under QEMU (`qemu_icount`):

- `just dispatch-budget`: at `fw-z` every [[request]] is within ±0.5 %, at `fw-3` within ±1.3 %. The exception is a call with an argument and an output: 1625 → 1703 sync and 1799 → 1880 async (+4.8 %). The replies are the same bytes.
- `just units-budget`: struct encode 214.8 → 212.9 and decode 203.1 → 202.5 per operation at `fw-z`, `Series` encode and decode within 0.2. At `fw-3` the `series_decode` frame grew from 248 to 280 B of stack.
- The `Series`, store, batcher, shared clock and FOC [[observe]] benches: within ±0.6 % at `fw-z` and −0.8 to +2.2 % at `fw-3`.
- `qemu-bit-io` at `fw-3`: some loops make a reader or writer and use it in the same function. They lose it from registers, because its address now goes to `new`. 64 nibbles read take 983 → 2189 instructions, written 1200 → 1918, 64 bools written 1259 → 1404. With `fast-io` (then `shrink_wrap_hot="inline"`) they are 983, 1198 and 1258 again. At `fw-z` they are within ±0.6 %.

`qemu-shared-clock-delta-packed` doesn't build at `fw-3`, before or after this change.

### At opt-level s

rePort ships at `opt-level = "s"`, so the same runs were repeated with the `fw-s` profile (`fw_budget --profiles fw-s`, Cortex-M3 under QEMU), before and after SW-74:

- `just dispatch-budget`: sync [[requests]] +0.1 to +0.7 % (a call with an argument 2066 → 2077), `use_async` −1.2 to −1.8 % (2182 → 2155). The replies are the same bytes. With `fast-io` the sync requests are about 0.5 % below before.
- `just units-budget`: struct encode 160.6 → 158.8 and decode 174.8 → 175.1 per operation. `Series` encode 94.3 → 94.5 and decode 368.1 → 368.3; flash 13274 → 13290 B.
- The bit-io, store columns, `Series` encode, shared clock, FOC [[observe]] and batcher benches: −0.18 to +1.34 % (`Series` encode +1.2 to +1.3 %). The bit-io loops on a local reader or writer are not slowed at `s`, unlike at `fw-3`. With `fast-io`: −1.1 to +1.9 % against before.
- rePort with `fast-io`: 410136 B of text against 402416 without (+7720 B), 408776 before SW-74.

So a firmware at `s` loses no per-item speed to SW-74, and `fast-io` costs it 7.7 KB for at most 2 %: rePort keeps the default.

### `fast-io` on hosts

The `--cfg` became the `fast-io` feature, which `std` turns on, so host builds changed and firmware builds did not. Measured 4 Nov 2026 on x86-64, the commit before the feature against the one after:

- `ww` (`cargo build --profile deploy -p wire_weaver_cli`): 35958324 → 35989028 B of text (+30704 B, +0.09 %).
- `tests/series/benches/bit_io.rs` (`cargo bench -p series --bench bit_io`), 14 alternating runs on a loaded PC, minimum (median):
  - `read_nib` −15.3 % (−6.8 %), `write_bytes + finish` −9.6 % (−7.2 %), `write_nib` −5.5 % (−6.9 %);
  - the [[event]] reply −4.2 % (−11.4 %);
  - the other primitives and the [[request]] decode within ±3 %;
  - `Series` encode with `DeltaPacked` slower: 22.0 → 25.3 ns minimum, +15.0 % (+12.9 %); `Series` decode +3.4 % (−1.7 %).
- Portwright and rePort: `fast-io` stays off, which a `compile_error!` behind `all(feature = "fast-io", target_os = "none")` checks. Their text moved by +96 B and −44 B. Builds of the same code with an unrelated change, such as a feature list or a build script, moved them by up to 200 B. The crate hashes reorder symbols under LTO.

## SW-72: one bound check for `MaxLen<_, N>`

`tests/flash_budget_api` had no `MaxLen` field before this item, so it got [`MaxLenBounds8` / `MaxLenBounds16`](flash_harness.md#the-servers) to measure against. Both builds were made in the same worktree, because the absolute path length changes the panic-location strings. The mean of the four shared-type kinds is identical in both runs, so the rest of the build is deterministic:

| thumbv6m, one more `MaxLen<&str, N>` property | z, sync | z, async | 3, sync | 3, async |
|------------------------------------------------|--------:|---------:|--------:|---------:|
| before: `if len > N` written at each of the four call sites | 236 B | 206 B | 324 B | 292 B |
| after: shared `check_max_len(len, max)`, plain `fn` | 236 B | 206 B | 324 B | 292 B |
| after, `#[inline(never)]` on `check_max_len` (what the item asked for) | 246 B | 205 B | 377 B | 337 B |
| `#[inline(never)]` vs before | +10 B | −1 B | +53 B | +45 B |

The estimate of 200-250 B for 9 copies in Portwright assumed that the duplicated copies could be merged away. They can't. Each copy still needs its own `N` to compare against, as a call argument either way. Nothing byte-identical is left for the linker or `MergeFunctions` to fold.

Forcing the check out of line with `#[inline(never)]` only adds the call's own overhead: argument setup, branch-and-link, and the `?` on its `Result`. The comparison it replaces is already as small as an immediate compare gets. At `fw-3` it costs even more, where the optimizer would have inlined a function this small for free. Left as a plain `fn`, the compiler inlines the check back at every site and lands on the bytes the duplicated form had. The plain `fn` gives one copy in the source to read, not a smaller binary, and it is what ships.

## Where to go next

- [What `Fixed` costs on a microcontroller](../articles/units_budget.md): the same [[method]] for typed numbers.
