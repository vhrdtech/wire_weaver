---
level: nomicon
---

# Code a server leaves out

The first measurements of a server showed code that a firmware carried and never ran. This page is the record
of the changes that took it out. Each table compares two builds made when the change landed, so read it on its
own: today's numbers are in [What a server costs in flash](../articles/flash_budget.md#the-recorded-numbers).

## The first baseline

Measured 3 Nov 2026 on wire_weaver master of that day (5e695078) plus the harness, bytes:

| thumbv6m, per resource            | z, sync | z, async | 3, sync | 3, async |
|-----------------------------------|--------:|---------:|--------:|---------:|
| floor, one method                 |   26286 |    27110 |   41158 |    41862 |
| call, no arguments or output      |      52 |       56 |     129 |       56 |
| call, an argument and an output   |     240 |       32 |     128 |       22 |
| property, read and write          |     193 |      172 |     263 |      158 |
| stream                            |     496 |      201 |     353 |      209 |
| call with types of its own        |     438 |       76 |     184 |       96 |
| mean of the four shared-type kinds |    245 |      115 |     218 |      111 |

The `Series` codec is linked in every server (36 symbols, 3796 B at `z`), though none of them observes anything. Neither the `Debug` names of `shrink_wrap::Error` nor the trait path lookup by name are in these servers: the first comes from a caller in a real firmware's stack, the second only with global traits in the API.

The per-kind numbers move with the inliner's choices, most in the `use_async` builds, where the arms of a level live inside one state machine. Compare the same cell before and after a change, and the mean for the overall trend. Compare only builds from the same checkout path: panic locations carry each source file's path, so a worktree at a shorter path is smaller by tens of bytes per file (one change looked 250 B better than it was, built in `/tmp`).

For scale: Portwright (`use_async`, `fw-z` with `opt-level = "z"`, 43 resources of many types) spent about 616 B per resource under the generated dispatcher at wire_weaver 8b7b80ed, and 41.4 KB in all, measured from its ELF by inlined frames.

## SW-69: hand-written `Error` Debug

Measured 3 Nov 2026, before (commit `f8f78726`, the harness alone) against after (with SW-69's hand-written `Debug`), bytes:

| thumbv6m, floor, one method | z, sync | z, async | 3, sync | 3, async |
|------------------------------|--------:|---------:|--------:|---------:|
| before                       |   26378 |    27202 |   41210 |    41914 |
| after                        |   26346 |    27166 |   41174 |    41878 |
| change                       |     −32 |      −36 |     −36 |      −36 |

The per-resource numbers (the "8 resources" row and every "one more X" row) don't move beyond ±1 B rounding, and the SW-69 check still reports "not linked" both before and after: none of this harness's servers formats `shrink_wrap::Error` with `Debug` or `Display`, so the ~450 B of variant names the feature item describes never reaches these builds either way. What moved is a small, constant-size remnant of the derived `Debug` impl that LTO didn't fully strip even though nothing called it. The bytes SW-69 actually saves show up only where a real on-target caller formats the error (or a type nesting it) through `core::fmt::Debug`: fixed in this repo at `ww_settings::Error` / `LoadReport` (`examples_mcu/nucleo_{g0b1re,h743zi2}` `settings.rs`, both already `defmt::Format`) and `ww_stream::store::RamRingError` (`examples_mcu/rp2` `usb_log.rs`, now behind `ww_stream`'s new `defmt` feature); Portwright's own `settings.rs` has the same shape of fix to make, on its own branch.

These absolute floor numbers run a little higher than the first baseline above (e.g. 26378 B against 26286 B at `fw-z, sync`), measured the same day: most likely the checkout path (see the note under that table), since this worktree's checkout path is longer than whatever path the baseline table was built from, and panic locations carry it per source file. The before/after pair here was measured back to back from the same checkout, so the diff between them is the number that matters regardless.

## Observe left out (SRV-54)

Server code stopped serializing whole `Event`s: the reply of a deferred method, introspection, stream sidebands and `ww_device`'s generic error are written in place, one writer per event kind (`ww_client_server::util`). `Event`'s serializer covers every `EventKind`, so any use of it linked the `Series<Second>` codec of observe's `sample_times`, the `StreamHead` writer and their `exact_units` code into every firmware. The body of `RequestKind::Observe` became a `RefBox<ObserveRequest>` (the same bytes), so only a server that observes links its decoder. Measured on f62c99f5 (before) and with the change (after), both built in the same worktree, bytes:

| thumbv6m                          | z, sync before | after | z, async before | after | 3, sync before | after | 3, async before | after |
|-----------------------------------|------:|------:|------:|------:|------:|------:|------:|------:|
| floor, one method                 | 26274 | 14510 | 27098 | 15502 | 40910 | 20086 | 41694 | 21118 |
| 8 resources, two of each kind     | 29482 | 18722 | 30454 | 19354 | 44458 | 23698 | 45194 | 24622 |
| call, no arguments or output      |    52 |    55 |    55 |    50 |   129 |   130 |    56 |    52 |
| call, an argument and an output   |   240 |   242 |    32 |    22 |   128 |   124 |    22 |    21 |
| property, read and write          |   193 |   173 |   172 |   179 |   263 |   226 |   158 |   212 |
| stream                            |   496 |   484 |   201 |   204 |   353 |   362 |   209 |   201 |
| call with types of its own        |   438 |   300 |    76 |    80 |   184 |   136 |    96 |    96 |
| mean of the four shared-type kinds|   245 |   238 |   115 |   114 |   218 |   210 |   111 |   122 |
| `Series` codec                    |  3796 |     0 |  3796 |     0 | 16286 |     0 | 16286 |     0 |

Of the floor's 11.8 KB at `z` (sync), the events written in place are about 11.2 KB and the lazy `Observe` body about 0.46 KB (0.87 KB at `3`), measured as two steps on ff395f1a. The 8-resource servers lose 1 KB less than the floor: their stream links the `StreamHead` writer again, which the floor carried before only through `Event`'s serializer. The per-resource cells stay within the inliner's noise. Firmware that observes is unchanged: `qemu-foc-observe` prints the same as before.

## No samples, no encoder (SRV-56)

A `+batched` property links a batcher, an outbox and the `Series` encoder for every column of its level, also on a firmware that never produces a row. [`observe_samples = false`](../advanced/observe_cells.md#a-firmware-that-takes-no-samples) leaves them out and keeps the property's `Batched` slot, its API and its wire shape. Three servers with the same 8 resources and 4 observed properties of `i32`, flash of the whole image on thumbv6m, bytes:

| thumbv6m                                   | z, sync | z, async | 3, sync | 3, async |
|--------------------------------------------|--------:|---------:|--------:|---------:|
| plain `+observe`                           |   29758 |    31098 |   44558 |    46814 |
| `+batched`, takes samples                  |   50174 |    51514 |   79798 |    82818 |
| `+batched`, `observe_samples = false`      |   29838 |    31170 |   44802 |    47082 |
| what the switch saves                      |   20336 |    20344 |   34996 |    35736 |
| what the `Batched` slots cost over plain   |      80 |       72 |     244 |      268 |

No sampler runs in these bins, so the middle row is what a firmware without a producer of rows paid before. No symbol of `shrink_wrap::series` or `ww_stream::batch` is left with the switch, and `just flash-budget` checks that.

Portwright (`use_async`, release at `opt-level = "z"`) with its `meter-samples` feature off went from 289,580 B to 266,404 B of text and data (−23,176 B) and 3,392 B less RAM. Dropping `+batched` from the API, which changes the wire, gave 266,268 B: keeping the wire shape costs 136 B. With `meter-samples` on the image keeps the same sizes, as it doesn't use the switch.

## Where to go next

- [Smaller dispatcher arms](flash_dispatcher.md): what each resource of an API costs.
