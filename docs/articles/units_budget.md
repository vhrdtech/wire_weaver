---
level: nomicon
---

# What `Fixed` costs on a microcontroller

`ww_si::Fixed<U, P, T, B>` carries the unit, the scale and the bounds of a number in its type, and is stored as
exactly `T`. The claim is that a firmware pays nothing for that, apart from the range check you asked for. This
chapter measures the claim with a program you can run again whenever [[Fixed]] changes.

## Two twins

The program is `examples_mcu/mcu_qemu/src/unit_budget.rs`. Every case has a plain twin and a `Fixed` twin that write
and read the same bytes. The hash of the written buffer and the values read back must be equal for the pair. Any
difference therefore comes from the type and not from the [[wire format]]. The types of the struct and [[property]] cases are:

```rust
--8<-- "examples_mcu/mcu_qemu/src/unit_budget.rs:types"
```

The range check is the one case where the two twins are written differently. The plain one is the `if` you would
write in a setter, and the `Fixed` one asks the type:

```rust
--8<-- "examples_mcu/mcu_qemu/src/unit_budget.rs:check"
```

| Case | Plain | `Fixed` |
|---|---|---|
| struct encode / decode (16 messages) | `PlainStatus` | `FixedStatus` |
| `Series` encode / decode (32 items, `DeltaPacked`) | `Series<u32>` | `Series<Fixed<Second, Micro, u32>>` |
| range check (64 values) | `if v <= 1000` | `Fixed<Ratio, One, u32, Range<0, 1000>>::try_new(v)` |

The functions under test are `#[inline(never)]` and named `plain_<name>` and `fixed_<name>`, so each one can be found
in the binary.

## What is measured

The build uses the settings a firmware ships with. `fw-z` in `examples_mcu/mcu_qemu/Cargo.toml` is fat link-time
optimization, one codegen unit and `opt-level = "z"`; `fw-3` is the same at `opt-level = 3`. Setting the level for
single library crates would not do, because generic code is compiled in the firmware's crate.

| Measure | How |
|---|---|
| instructions | counted between two marker calls on a Cortex-M3 under QEMU: exact and repeatable, but not cycles |
| flash | the whole image with only the plain cases against one with only the `Fixed` cases, and each function's own code |
| stack | the frame of each function (`-Z emit-stack-sizes`) |
| cycles | the cycle counter of an STM32H725 at 540 MHz, caches on |

A function listed as *folded* has no code of its own: the linker found it identical to its twin and kept one copy.

```sh
just units-budget                          # instructions, flash and stack at fw-z
just units-budget --profile fw-3
just units-budget --qemu-host <other-pc>   # for a PC without qemu-system-arm
just units-budget --cycles --probe VID:PID # also on the board; replaces its firmware
just units-budget --cycles --no-qemu ...   # the board alone, on a PC without QEMU
```

## The recorded numbers

```console
--8<-- "docs/generated/measured/commit.txt"

--8<-- "docs/generated/measured/units_fw_z.txt"
```

```console
--8<-- "docs/generated/measured/units_fw_3.txt"
```

## What the numbers say

- Every pair takes the same number of instructions at both levels, within 0.1 per item. `Fixed` costs no time
  here.
- Stack frames are equal in every pair.
- The range check is one function at both levels, since one twin is folded into the other. `Range<0, 1000>` *is* the
  `if` you would have written, and it replaces the check a setter needs anyway.
- The image with the `Fixed` cases is 44 bytes larger at `fw-z` and 80 bytes larger at `fw-3`. At `fw-z` the
  `Fixed` decoder of the `Series` is 24 bytes longer than the plain one, though both take the same number of
  instructions here. [Proving `Fixed` free](../nomicon/fixed_proof.md) compares the code itself.

## Cycles on the board

The same cases ran on an STM32H725IG (Cortex-M7 at 540 MHz, instruction and data caches on), at both levels. The
cycle counter counted them on 29 November 2026. Warm run first, cold run in brackets. The bytes and hashes match
the QEMU run.

```console
--8<-- "docs/generated/measured/units_cycles_fw_z.txt"
```

```console
--8<-- "docs/generated/measured/units_cycles_fw_3.txt"
```

- `Fixed` costs no cycles either: every pair is within 1 % of its twin, except the `Series` decoder at `fw-z`, where
  `Fixed` is 3 % faster (681.8 against 703.5). The decoders have the same instruction count, so the difference
  comes from where the linker put the code. [Proving `Fixed` free](../nomicon/fixed_proof.md) shows how much a
  rebuild moves it.
- These cycles were counted before the struct encoder lost its `memcpy` call and the `Series` decoder its second
  walk (see [Since the first baseline](#since-the-first-baseline)). They match the 264.8 and 660.8 instructions of
  that build, not the ones above.
- A cycle is not an instruction. At `fw-z` the struct encoder took 297 to 299 cycles for 265 instructions. The
  `Series` decoder took 682 to 704 for 661, and the range check 8.8 for 10.2. Only the range check, a few register
  instructions, runs faster than one instruction a cycle.
- `fw-3` takes 0.5 to 0.8 times the cycles of `fw-z` for the struct and `Series` cases.

## Since the first baseline

The first measurement, on 27 October 2026, gave these instructions per operation:

| Case | `fw-z` plain | `fw-z` `Fixed` | `fw-3` plain | `fw-3` `Fixed` |
|---|---|---|---|---|
| struct encode | 212.8 | 202.8 | 134.8 | 126.8 |
| struct decode | 201.1 | 186.1 | 186.2 | 174.3 |
| `Series` encode | 100.7 | 100.7 | 82.5 | 82.5 |
| `Series` decode | 424.0 | 424.0 | 324.0 | 324.0 |
| range check | 10.2 | 10.2 | 6.5 | 6.5 |

At `fw-z` the whole image took 13 714 bytes of flash with the plain cases only, and 13 714 with the `Fixed` cases
only (+0). At `fw-3` it took 20 150 and 20 218 bytes (+68). Stack frames were equal in every pair (72, 80, 136 and 256 bytes at
`fw-z`), and the range check's frame was 16 bytes at `fw-z`. No wide arithmetic was linked for the `u64` field:
`Fixed` has its own storage trait and doesn't turn on `ww_numeric`'s `u64`.

The struct twins then differed by 5 to 7 % and their code was not the same. Today both twins match. Two costs
grew since, for plain integers and `Fixed` alike:

- Decoding a `Series` went from 424.0 to 464.2 instructions per item at `fw-z`, and from 324.0 to 329.2 at `fw-3`.
  SW-87 in `shrink_wrap` stopped keeping column cursors in a decoded `Series`, and `iter()` then walked every column
  again to find them. On 29 November 2026 that took 660.8 instructions per item at `fw-z` and 477.6 at `fw-3`, against
  450.9 and 323.9 one commit before.

  Now `iter()` doesn't check the columns a second time and doesn't walk the last one. The loops per item are the
  same instructions as before SW-87. The 13.3 and 5.3 instructions per item left are a cost per `Series`, spread over
  its 32 items. The decoder reads the column header again and builds the cursors.

  The plain decoder's stack frame is 224 bytes at `fw-z` (256 before SW-87) and 192 at `fw-3` (280). The whole image
  is 272 bytes larger at `fw-z` than before SW-87 and 128 at `fw-3`.
- Encoding the struct went from 212.8 to 264.8 instructions at `fw-z` on 18 November 2026, and is 185.8 since
  29 November. SW-83 in `shrink_wrap` added calls of `copy_from_slice` to `BufWriter`. With more call sites, LLVM
  stopped inlining it at `opt-level = "z"`. The 8 bytes of the `u64` field then went through a call of `memcpy`: 52
  more instructions per message.

  Since `shrink_wrap` 0f25992 the 8- and 16-byte numbers are a store of their width, whatever the inliner decides.
  That took the struct encoder below the first baseline, to 185.8 at `fw-z` and 128.1 at `fw-3`. The whole image got
  296 bytes smaller at `fw-z` and 92 at `fw-3`. Stack frames didn't change.

## Not measured yet

- **The rest of the units.** The program has cases for `Fixed` alone. Points, rounding conversions and levels have
  none yet.

## Where to go next

- [Proving `Fixed` free from the binaries](../nomicon/fixed_proof.md): the same pairs, instruction by instruction, on
  three kinds of cores.
