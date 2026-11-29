---
level: nomicon
---

# Proving `Fixed` free from the binaries

A count of instructions on one core says little about another. The code itself says more: identical instructions cost
identical cycles on any silicon. So the pairs of [What `Fixed` costs](../articles/units_budget.md) are also compared
in the binaries, and a board is needed only for a pair that differs.

## The comparison

The same program is built for the Cortex-M0 and M0+ (`thumbv6m-none-eabi`), the M4F and M7
(`thumbv7em-none-eabihf`) and the M33 (`thumbv8m.main-none-eabihf`), each at `fw-z` and `fw-3`. Every `plain_*` and
`fixed_*` pair is disassembled with `llvm-objdump` and compared instruction by instruction.

```sh
just units-elf                                  # six builds, one table each, all pairs
just units-elf --targets thumbv7em-none-eabihf  # one core
```

A line is compared as its mnemonic and operands with addresses removed. A branch keeps its relative offset. A call
keeps its callee, and a callee with another name, such as `PlainStatus::ser_shrink_wrap` against
`FixedStatus::ser_shrink_wrap`, is followed and compared the same way. A value loaded relative to the program counter
keeps the word it loads. A value that points into the image, such as a panic location in read-only data, counts as "a
pointer": the thing it points to is not compared. The tool is `examples_mcu/fw_budget/src/elf_diff.rs`.

## The recorded result

```console
--8<-- "docs/generated/measured/commit.txt"

--8<-- "docs/generated/measured/units_elf.txt"
```

Three pairs differ, and they are the same one: the `Series` decoder at `fw-z`, on each core. Everywhere else the two
twins are the same code, or one is folded into the other, so there `Fixed` is free on every core and nothing is left
to measure.

The proof covers code only. It says nothing about the cost of the memory a pointer leads to, or about cache and wait
states, which can matter only where the code differs. Cycles for the pair that differs are measured on a board below.

## Cycles on silicon

The `Series` decoder at `fw-z` is the one pair whose code differs on the Cortex-M7 too, so it was run on an STM32H725IG
at 540 MHz with the caches on, with the cycle counter (DWT `CYCCNT`), together with the other pairs. Warm run first,
cold run in brackets, at `fw-z`:

```console
--8<-- "docs/generated/measured/units_cycles_fw_z.txt"
```

At `fw-3`, where the proof found the code identical for `Series` and different for the structs:

```console
--8<-- "docs/generated/measured/units_cycles_fw_3.txt"
```

- The `Fixed` decoder is not slower: 681.8 cycles per item against 703.5, 3 % fewer, though its code is 24 bytes
  longer. The instruction count is the same for both (660.8).
- No pair is slower than its twin by more than 1 % outside the cache effects of the first run. `Series` encode and the
  range check are the same code and the same cycles. The struct pairs, whose code differs, are within 1 %.
- Layout moves a number more than `Fixed` does. The same sources linked with one more instruction after the measured
  part gave 747.4 and 720.2 cycles for the two `Series` decoders, 6 % more, with the same 4 % gap. A pair of this size
  does not show a cost of `Fixed`; it shows where the linker put the functions. The same ELF gives the same cycles on
  every run.

## The first result

On 27 October 2026 the struct pairs differed too. The M4F and M33 gave the same table:

| Pair | M0+ `fw-z` | M0+ `fw-3` | M4F / M33 `fw-z` | M4F / M33 `fw-3` |
|---|---|---|---|---|
| range check | identical (folded) | identical (folded) | identical (folded) | identical (folded) |
| `Series` encode | identical (99 instr.) | identical (405) | identical (68) | identical (354) |
| `Series` decode | differs, 145 / 133 instr. | identical (231) | differs, 83 / 76 | identical (188) |
| struct encode | differs, 65 / 69 | differs, 111 / 113 | differs, 49 / 51 | differs, 80 / 84 |
| struct decode | differs, 60 / 64 | differs, 94 / 99 | differs, 48 / 54 | differs, 60 / 75 |

(Plain / `Fixed` instructions in the function body.) The cause was not the integer. A plain `u32` field of a derived
struct was written with the derive's built-in latched write, which checks for an error once per struct, while a
`Fixed` field went through `Fixed`'s own serializer, which checked per field. The bytes were the same. The record
above shows both struct pairs identical.

## Adding a case

A new piece built on `Fixed` adds its pair to `Case` in `unit_budget.rs`, as a `<group>: plain` and a
`<group>: Fixed` entry. The recipes above then print it, and `just book-budgets` records it for this book.

## Where to go next

- [Protocol and model](../std_library/ww_client_server.md): the requests and events a server speaks.
