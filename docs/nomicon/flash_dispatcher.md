---
level: nomicon
---

# Smaller dispatcher arms

An arm of the [[dispatcher]] is repeated for every resource of an API, so each byte in it counts many times.
Two changes made the arms small: only what differs between [[resources]] stays in them, and errors are written
where they happen. The tables compare the builds before and after each change.

## Dispatcher arms: only what differs (SRV-51)

Every call, read and write arm of the generated [[dispatcher]] used to carry the whole reply inline. That was the [[event]] kind builder, a `map_err` per fallible step, the `seq != 0` check, the serializer call and the full `RpcResult` / `GetResult` / `SetResult` match. In a `no_alloc` [[server]] an arm now keeps only what differs per [[resource]]. It decodes the arguments or the value (`ww_client_server::dispatch::des`) and calls the [[handler]].

Then it hands the handler's whole result to a shared reply path in `ww_client_server::dispatch`. The paths are `#[inline(never)]` and generic over the value and user error types, so a firmware has one copy per type, not one per resource. Every error site of a level goes through one cold constructor, `dispatch::err`. The reply bytes are the same (TEST-31), and so are the handler signatures.

What each kind of resource generates:

| resource, model                     | the arm                                                              | shared path                                  |
|-------------------------------------|----------------------------------------------------------------------|----------------------------------------------|
| method, `immediate` or `deferred`   | decode the arguments, call                                           | `reply_call`: the output, nothing for `Deferred` (answered later), or `Unimplemented` |
| property, `get_set`, write          | decode the value, call the setter                                    | `reply_set` (`reply_set_unit_err` without a user error type) |
| property, `get_set`, read           | call the getter                                                      | `reply_get` (`reply_get_unit_err`)           |
| property, `value_on_changed`, write | decode, compare, store, mark observed, call `changed_..`             | `reply_ok`                                   |
| property, `value_on_changed`, read  | nothing: the field is the answer                                     | `reply_value`                                |
| `const`                             | the constant or its `fn`                                             | `reply_value`                                |
| array of resources, no index        | `valid_indices_..`                                                   | `reply_value`                                |
| plain stream, open                  | decode the arguments, call                                           | `reply_open_plain`                           |
| counted or reliable stream, open    | decode, call, start the session                                      | `reply_opened`                               |
| stream or sink sideband             | call the sideband handler                                            | `reply_sideband`                             |
| sink write                          | decode, call                                                         | `reply_ok`                                   |

A variant that the handler's type allows but its model doesn't expect keeps its old answer, now in the shared path. An `immediate` [[method]] that returns `Deferred` sends nothing, and a [[stream]] function that defers is refused. A `no_alloc = false` server (a host) keeps the inline arms: its replies grow into a buffer of their own (CLT-55).

Measured 3 Nov 2026, before (master c440491e plus the harness) and after, both built in the same worktree, bytes:

| thumbv6m                           | z, sync before | after | z, async before | after | 3, sync before | after | 3, async before | after |
|------------------------------------|------:|------:|------:|------:|------:|------:|------:|------:|
| floor, one method                  | 14230 | 14502 | 15322 | 15730 | 20054 | 20434 | 21166 | 21758 |
| 8 resources, two of each kind      | 18438 | 17686 | 19098 | 18758 | 23670 | 24054 | 24674 | 25198 |
| call, no arguments or output       |    55 |    56 |    52 |    45 |   130 |    59 |    52 |    56 |
| call, an argument and an output    |   242 |    22 |    21 |    26 |   124 |    16 |    23 |    23 |
| property, read and write           |   173 |   110 |   157 |   110 |   226 |   136 |   172 |   116 |
| stream                             |   484 |   154 |   196 |   168 |   362 |   166 |   202 |   192 |
| call with types of its own         |   300 |    96 |    64 |    96 |   136 |    60 |    96 |    96 |
| mean of the four shared-type kinds |   238 |    86 |   106 |    87 |   210 |    94 |   112 |    97 |

The per-resource cells include the handlers' own bodies: a [[property]]'s getter and setter are 48 B of the 110. The floor grows by 270-590 B, the shared paths that a one-method server now links. A server with more than a few resources is smaller. At `fw-3` the 8-resource server is still 380-520 B larger, as each shared path inlines its serializers there. Every cell is steadier than before: the arms no longer decide whether LLVM inlines a level into its caller.

The first step alone, the cold error constructor without the shared reply paths, isn't worth it on its own. Measured by itself, it made the 8-resource server 16-492 B smaller, but the floor grew 220-460 B. The per-resource cells got worse too, such as a stream from 484 to 786 B at `z`, sync. The arms still built their replies inline around the calls.

Instructions per [[request]], `just dispatch-budget` (Cortex-M3 under QEMU), warm run:

| request                         | z, sync before | after | z, async before | after | 3, sync before | after | 3, async before | after |
|---------------------------------|------:|------:|------:|------:|------:|------:|------:|------:|
| call, no arguments or output    |  2488 |  2579 |  2641 |  2739 |  1375 |  1388 |  1552 |  1542 |
| call, an argument and an output |  2723 |  3096 |  2869 |  3276 |  1647 |  1693 |  1806 |  2089 |
| property read                   |  2466 |  2567 |  2619 |  2725 |  1373 |  1395 |  1534 |  1534 |
| property write                  |  2596 |  2694 |  2748 |  2854 |  1458 |  1483 |  1636 |  1637 |
| stream open                     |  3541 |  3627 |  3695 |  3788 |  1979 |  1990 |  2143 |  2130 |
| stream close                    |  2260 |  2528 |  2405 |  2684 |  1375 |  1374 |  1538 |  1523 |
| error: bad path                 |  2712 |  3077 |  2858 |  3259 |  1679 |  1765 |  1835 |  2162 |
| error: kind not taken           |  2490 |  2858 |  2636 |  3037 |  1512 |  1598 |  1653 |  1978 |

The replies are the same bytes. Nearly all of the increase is `compiler_builtins`' `memcpy`, a byte loop at `opt-level = "z"`: 262 → 597 instructions for the call with an argument. It copies each level's 16-20 B `Result<WrAction, Error>`, now built by an out-of-line path and moved up through the levels. [SRV-52](#errors-written-in-place-srv-52) writes errors in place and returns a small `WrAction`, which removes those copies.

## Errors written in place (SRV-52)

Every level of the [[dispatcher]] returned `Result<WrAction, Error>` and passed it up with `?`, and the root wrote the error. That `Result` is 16-20 B, so each level copied it into its caller's. LLVM spent `Try::branch`, `map_err` and the copies on every error site and every return.

Now a level gets a small context, `ww_client_server::dispatch::Dispatch`, and returns a one or two byte `WrAction`. The context holds the [[request]], the path, the writer's state where the reply starts, and whether the request is an element of a multi request. One cold function, `dispatch::err`, writes an error where it happens: it rewinds the writer to where the reply starts and writes the `Error` there. The level then returns `WrAction::WrittenErr`.

A level no longer carries the [[event]] kind builder up either: the root knows where the reply starts and fills in the kind's nibble there. In a multi request each element's errors are written where the element starts. Only when not even the error fits does the root return `WrAction::Failed`'s `shrink_wrap::Error`, as before. The reply bytes are the same (TEST-31).

Measured 3 Nov 2026 against SRV-51 (commit `6059e1a8`) and the SRV-51 baseline above, in the same worktree, bytes:

| thumbv6m                           | z, sync SRV-51 | SRV-52 | z, async SRV-51 | SRV-52 | 3, sync SRV-51 | SRV-52 | 3, async SRV-51 | SRV-52 |
|------------------------------------|------:|------:|------:|------:|------:|------:|------:|------:|
| floor, one method                  | 14502 | 14506 | 15730 | 15638 | 20434 | 20450 | 21758 | 21574 |
| 8 resources, two of each kind      | 17686 | 17370 | 18758 | 18258 | 24054 | 23694 | 25198 | 24598 |
| mean of the four shared-type kinds |    86 |    86 |    87 |    88 |    94 |   104 |    97 |    96 |

Against the baseline before SRV-51, the 8-[[resource]] server is now 1068 B smaller at `z` sync and 840 B smaller async. At `fw-3` it is the same size: +24 B sync, −76 B async. The saving grows with the number of levels a request passes: these [[servers]] have two.

Instructions per request, `just dispatch-budget` (Cortex-M3 under QEMU), warm run, before SRV-51 → after SRV-52:

| request                         | z, sync before | after | z, async before | after | 3, sync before | after | 3, async before | after |
|---------------------------------|------:|------:|------:|------:|------:|------:|------:|------:|
| call, no arguments or output    |  2488 |  2284 |  2641 |  2428 |  1375 |  1375 |  1552 |  1559 |
| call, an argument and an output |  2723 |  2742 |  2869 |  2891 |  1647 |  1624 |  1806 |  1807 |
| property read                   |  2466 |  2268 |  2619 |  2412 |  1373 |  1388 |  1534 |  1554 |
| property write                  |  2596 |  2399 |  2748 |  2543 |  1458 |  1475 |  1636 |  1659 |
| stream open                     |  3541 |  3326 |  3695 |  3472 |  1979 |  1974 |  2143 |  2144 |
| stream close                    |  2260 |  2252 |  2405 |  2398 |  1375 |  1374 |  1538 |  1544 |
| error: bad path                 |  2712 |  2724 |  2858 |  2874 |  1679 |  1697 |  1835 |  1881 |
| error: kind not taken           |  2490 |  2501 |  2636 |  2653 |  1512 |  1532 |  1653 |  1699 |

At `z` the answers take 6-8 % fewer instructions than before SRV-51, the error paths 0.4-0.6 % more; at `fw-3` everything is within 3 %. The future of `process_request_bytes` in the `use_async` server is 528 B, 16 B more than before (512 B): the context the root keeps across its await.

One kind got dearer through SRV-51 and SRV-52, measured with SW-72's `MaxLenBounds` kind. A `MaxLen<&str, N>` [[property]] with a different `N` each costs 309 B at `z` sync, against 236 B before. It costs 316 B async (206 B before), 526 B at `fw-3` sync (324 B) and 516 B async (292 B). The shared paths are generic over the value type, so every distinct type gets its own `des`, `reply_value` and `reply_get_unit_err`. That is 164 B per type at `z`, and 360 B at `fw-3`, where `des` inlines the whole `&str` decoder.

Calls with types of their own got cheaper all the same, from 300 to 96 B at `z`, as their [[serdes]] is per type anyway. Making the value paths take erased serializers is [SRV-55](flash_reply_paths.md#reply-paths-without-a-copy-per-type-srv-55). Making `des` a plain `#[inline]` is no fix: `MaxLen` goes from 526 to 478 B at `fw-3`, but a call with its own types from 107 to 196 B.

## Where to go next

- [One copy of each reply path](flash_reply_paths.md): the same idea, one step further, for the types.
