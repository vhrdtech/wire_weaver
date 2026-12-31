---
level: advanced
---

# Limits and cost

A module slot gets its size when the firmware is built, so its limits are fixed and a bench measures its cost once. This page gives both: the limits a [[mount module]] must fit, then the cost of a slot and of each interpreter. All numbers come from the benches named with them. QEMU counts instructions and the board counts cycles, and the two are not the same thing.

## Limits

- A module holds at most 16 traits (`MODULE_TRAITS_MAX`), whose paths take 48 ids together (`MODULE_TRAIT_IDS_MAX`), each at most 14 levels deep (`MODULE_TRAIT_DEPTH_MAX`). `load` refuses a module past them with `LoadError::TooManyTraits` or `TraitsTooDeep`. The slot never serves part of a module's traits.
- `GlobalCompact` doesn't reach a trait of a dependency crate that the module's model leaves out, because it carries no `ww_global` id there. `GlobalFull` does.
- One `ModuleSlot` serves all [[clients]] of the device. It tells 7 of them with something open apart. What an eighth opens stays open until the firmware calls `link_lost()` or the module goes.

## A slot with a linked module

The `qemu-mount-module` bench in `examples_mcu/mcu_qemu` measures a slot with `mount_backend_api`'s hub, `MSG` 128 and `OUT` 256, on a Cortex-M3 under QEMU. The stack is painted below each call.

| Step                                        | `fw-z` instructions | `fw-z` stack | `fw-3` instructions | `fw-3` stack |
|---------------------------------------------|--------------------:|-------------:|--------------------:|-------------:|
| `load` (decode model, trait table, hash)    |             112 695 |      6 176 B |              99 963 |      6 712 B |
| `presence`                                  |                 290 |         96 B |                 523 |         88 B |
| `forward_blocking` of a call                |               5 581 |      1 792 B |               3 497 |      1 520 B |
| `forward_blocking` of a stream open         |               7 046 |      1 792 B |               4 241 |      1 520 B |
| `forward_blocking` of a first `Observe`     |              10 671 |      1 792 B |               6 490 |      1 928 B |
| `forward_blocking`, observer 1 of 2 stops   |               8 030 |      1 792 B |               4 819 |      1 852 B |
| `forward_blocking`, refused `MountChanged`  |                 770 |        952 B |                 380 |        868 B |
| `poll_blocking`, one item                   |               3 476 |        776 B |               2 092 |        716 B |
| `global_into_mount`, an absolute path       |                 729 |        636 B |                 517 |        480 B |
| `global_into_mount`, `GlobalFull` to `Lamp` |               6 356 |      1 128 B |               4 359 |      1 024 B |

The slot takes 3 328 B of RAM at these sizes, 584 B of it the trait table. Most of `load`'s stack is the decode of the [[borrowed]] `ApiBundle`. A walk of the model per [[request]] instead of the table would cost about 69 000 instructions and 8 KB of stack each time.

The whole bench is 91 714 B of flash at `fw-z`. The slot's code is about 12 KB of it, the SHA-256 of the model hash 7 KB, and decoding the model at `load` 8 KB. Global paths add about 9 KB. Of that, 3.2 KB decodes the model's items, and 1.1 KB decodes a `Request`, which a firmware's dispatch has already.

## The interpreters on B135B

The wasm slot firmware measures the module `add(a, b)` of the example guest on B135B:

- an STM32H725 at 540 MHz, I- and D-cache on, the images in flash;
- the cycles counted by DWT `CYCCNT`;
- the stack painted below the [[handler]];
- the heap counted by the firmware's allocator.

The firmware is built at its shipping profile, `opt-level = "z"`. The guest image is 19.3 KB prepared, or 15.3 KB without the side table. Its model is 111 B, and its memory one 64 KiB page with a 4 KiB stack.

| `opt-level = "z"`                                 | wasefire-interpreter 0.5 | wasmi 2.0 |
|---------------------------------------------------|-------------------------:|----------:|
| Flash, the interpreter and its glue               |                  76.0 KB |    527 KB |
| Heap after `load`                                 |                  9 288 B | 156 600 B |
| Heap peak during `load`                           |                  9 428 B | 167 160 B |
| Heap after 100 calls                              |                  9 288 B | 156 664 B |
| Instantiate, cycles                               |                3 554 622 | 18 211 041 |
| Instantiate, stack                                |                  1 400 B |   5 824 B |
| A call, `process` cycles (median of 100)          |                3 913 285 |   136 191 |
| A call, the slowest of the 100                    |                3 918 836 |   139 729 |
| A call, the slot's whole `forward`, cycles        |                3 920 335 |   143 667 |
| A call, stack                                     |                    896 B |     656 B |

- Flash is the firmware with the interpreter less the one without it, the two images (38.8 KB) left out.
- wasmi's heap is the guest's 64 KiB page, its 16 KiB stack, and the code of every function, translated at load. wasefire-interpreter takes only the memory it is given, 8 KiB here.
- wasmi's 64 B after the calls is its frame stack, grown at the first call.
- The slot's own `load` is the same for both: 62 000 cycles and 6 656 B of stack, the model's decode above.

wasefire-interpreter executes the binary in place, about 29 times slower than wasmi per call. It is the call itself: `add` runs about 6 400 wasm instructions (wasmi's fuel), some 600 cycles each. Looking up the export and the side table takes under 0.1 % of a call (156 ns of 177 µs on the host). Nothing is validated per call.

At `opt-level = 3`, wasefire-interpreter takes 1 328 148 cycles to instantiate and 1 057 376 per call, with 780 B of stack. At that level wasmi doesn't fit the 1 MB of flash, alone (524 B over) or next to wasefire-interpreter.

The `numbers` test of `examples/wasm_slot` prints these from the board.

## Where to go next

This page ends the chapter on serving an API in a process, a service and a slot. The next chapter, [Units in depth](../std_library/units_in_the_model.md), turns to the numbers an API carries: how units, [[points]] and indices appear in the API model.
