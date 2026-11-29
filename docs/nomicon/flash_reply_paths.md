---
level: nomicon
---

# One copy of each reply path

A generic function is compiled once for every type it is used with. In a server this multiplies the reply
code by the number of types in the API. This page shows how the reply paths, and later the lookup of global
paths, came to exist once.

## Reply paths without a copy per type (SRV-55)

After SRV-51 and SRV-52 the shared reply paths (`reply_call`, `reply_value`, `reply_get`, ...) were generic over the value type, so a firmware had one copy of each path per type, with the type's serializer inlined in it. In Portwright that was 177 functions and 25.8 KB, and the firmware was 14.2 KB larger than before SRV-51. Three changes take that back:

1. The generic entry points in `ww_client_server::dispatch` are `#[inline(always)]`. They only match the handler's result and pass the value on as an `ErasedValue`: a pointer to it and a `fn` pointer to a small thunk around its type's `ser_shrink_wrap`. Each path behind them is compiled once per server mode. `SerializeShrinkWrap` has associated constants and is not dyn-compatible, and a `&dyn` of a helper trait would add a 16 B vtable per type, so the handle is a plain `fn` pointer. Whether the type is unsized is a separate `bool` argument, not a field: LLVM drops it from every path of a server without `multi_req`.
2. `MaxLen<T, N>` decodes through `des_bounded::<T>(rd, N)` (`#[inline(never)]` in `shrink_wrap`), one copy per `T` instead of one per bound: a `&str` decoder used to be inlined into each `N`'s `des`.
3. `ww_device::Server::handle` polls its state machine in a function of its own (`PollOutOfLine`). Once the dispatcher got smaller, LLVM inlined `handle` into Portwright's server task, and with it what both call (`poll_properties`, `observe_request`, the writers): the task went from 24.6 KB to 45.0 KB while `handle`'s 14.2 KB went away, 6.2 KB more in all.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/reply_paths.svg"
<figcaption>The path of a method's reply. Only the arm and the small thunk exist more than once.</figcaption>
</figure>

The erased value is two words, made at the call site:

```rust
--8<-- "ww_client_server/src/dispatch.rs:erased"

--8<-- "ww_client_server/src/dispatch.rs:erased_new"
```

Making the per-type wrappers `#[inline(never)]` instead (one small function per type that matches and calls the erased path) was tried and is 7.5 KB worse in Portwright: LLVM inlines the serializer thunks back into them. `des` stays generic: it is the type's decoder and a `BufReader`, nothing to share.

Real firmware, text + data in bytes, every build in the same paths (so that panic locations weigh the same):

| firmware                                      | c440491 (before SRV-51) | f5f88ea (SRV-52) |  SRV-55 |
|-----------------------------------------------|------------------------:|-----------------:|--------:|
| Portwright 1965884, release (`z`)  |                 317,996 |          332,184 | 314,972 |
| Portwright, its dev profile (`opt-level = 3`), FLASH overflowed by |   6,148 |           16,532 |     960 |
| portwright_template 856c389, release (`z`)       |                         |          135,676 | 132,164 |

In Portwright `ww_client_server::dispatch` went from 177 functions and 25,790 B to 116 and 15,556 B. 52 of them are the serializer thunks (7,978 B), 50 are `des` (6,576 B): what is left per type is the type's own serdes. In portwright_template the dispatch functions went from 11,260 B to 9,270 B.

TEST-30 (`just flash-budget`, thumbv6m), SRV-52 → SRV-55, bytes:

| thumbv6m                           | z, sync SRV-52 | SRV-55 | z, async SRV-52 | SRV-55 | 3, sync SRV-52 | SRV-55 | 3, async SRV-52 | SRV-55 |
|------------------------------------|------:|------:|------:|------:|------:|------:|------:|------:|
| floor, one method                  | 14514 | 14418 | 15646 | 15462 | 20458 | 20262 | 21582 | 21306 |
| 8 resources, two of each kind      | 17378 | 17402 | 18266 | 18250 | 23698 | 23606 | 24602 | 24530 |
| mean of the four shared-type kinds |    86 |    86 |    88 |    86 |   104 |   102 |    96 |   100 |
| call with types of its own         |    96 |    94 |    96 |    99 |   107 |   130 |    98 |    96 |
| `MaxLen<&str, N>` property, a different `N` each | 309 | 194 | 316 | 230 | 526 | 256 | 516 | 242 |

The `MaxLen` kind is below its cost before SRV-51 (236, 206, 324 and 292 B) except at `z` with `use_async`, 24 B above. A call with types of its own is 23 B dearer at `fw-3` sync. The harness's resources share their types, so the per-type copies SRV-55 removes are few there; a real API has a type per resource or two.

Instructions per request (`just dispatch-budget`, Cortex-M3 under QEMU) are within 1.5 % of SRV-52 in every cell. A call without arguments or output costs 17-23 more (2284 → 2307 at `z` sync, 1375 → 1395 at `fw-3` sync, 1.0-1.5 %); every other request is within 0.3 %. The thunk is one indirect call per reply. The reply bytes are the same (TEST-31 and the replies' hashes).

## Global trait paths by hash (SRV-53)

Every server had a function that matched the crate and trait names of a `GlobalFull` request against every trait of its API as strings, with a version check per arm, and the names in flash (862 B of code and 240 B of names in Portwright). Now a server with introspection has no global lookup at all: the client resolves a global path from the introspection data and sends the absolute one. A server without introspection keeps a `const` table of the reachable traits, each a 32-bit FNV-1a hash of crate and trait name, the crate's major and minor and the trait's path, looked up by one shared function, `ww_client_server::dispatch::global_full_path`, that hashes the request's names. See [Addressing](../api/addressing.md#who-resolves-a-global-path).

Measured 3 Nov 2026 against SRV-52 (master `f5f88ea4` plus the `Globals*` kind), in the same worktree, bytes:

| thumbv6m                                          | z, sync before | after | z, async before | after | 3, sync before | after | 3, async before | after |
|---------------------------------------------------|------:|------:|------:|------:|------:|------:|------:|------:|
| floor, one method (introspection on)              | 14566 | 14410 | 15694 | 15554 | 20474 | 20354 | 21598 | 21454 |
| 8 resources, two of each kind (introspection on)  | 17434 | 17166 | 18326 | 18082 | 23718 | 23330 | 24622 | 24366 |
| one more trait reached by a global path, introspection off |   120 |    80 |   128 |    87 |   131 |   114 |   280 |   268 |
| mean of the four shared-type kinds                |    86 |    89 |    88 |    88 |   104 |   104 |    96 |   100 |

The servers with introspection are 120-156 B smaller at the floor, 244-388 B with the eight resources, whose lookup had two traits (the root and `Base`) instead of one. Without introspection one more trait costs 80 B instead of 120 B at `z` sync, and no crate or trait name is in flash (`GlobalTrait15` and `flash_budget_api` were before). The means moved by 0-4 B, within the per-kind noise the baseline describes. Instructions per `GlobalFull` request were not measured again (no QEMU on the PC that ran this); the hash is one multiply per byte of the names, where the string match compared them with every trait's.

Real firmware, release (`z`), introspection as each ships (on, so no global lookup), text + data in bytes, both builds in the same paths, master `512f59e` (SRV-55) against this change:

| firmware                                     | 512f59e (SRV-55) | SRV-53 |   change |
|----------------------------------------------|-----------------:|-------:|---------:|
| Portwright 9427643                 |          314,892 | 312,476 |  -2,416 |
| portwright_template 856c389                      |          132,148 | 130,280 |  -1,868 |

Both lose more than the 1,102 B the lookup had in Portwright on SRV-52; where the rest comes from was not broken down by symbol.

## Where to go next

- [Reader and writer code](flash_plumbing.md): the code under every serializer.
