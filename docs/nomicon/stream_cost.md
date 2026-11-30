---
level: nomicon
---

# What counted and reliable streams cost

Counted and [[reliable streams]] are behind the `streams` feature of `ww_client_server` and `ww_stream`. The feature is on
for hosts and off in a firmware built with `default-features = false`. How to turn it on is on
[the device side](../advanced/lossless_device.md#the-streams-feature).

A firmware with only plain [[streams]] then does not link the `Ack`, `Resend` and `Query` [[sideband]], the resume cursors, the
codecs or their 64-bit position readers. The saving, together with the `multi` feature, on a Cortex-M0+ at
`opt-level = "z"`:

| What | Saved |
|---|---|
| Flash of a server with one method | 1652 B of 14238 B |
| Instructions to decode and dispatch a plain call or read | about 12 % |
| Cycles of the same on a Cortex-M7 | about 8 % |

The full tables are in [Code size](../serdes/code_size_hot_paths.md#request-kinds-a-firmware-leaves-out-multi-and-streams).

Such a firmware answers the [[requests]] it does not know with `OperationNotSupported`:

| Request | Answered at |
|---|---|
| `SinkWrite` | `err_seq::REQUEST_KIND_UNKNOWN` (61) |
| `Ack`, `Resend` or `Query` for a plain stream | the stream's `KIND_NOT_TAKEN` |

The bytes of these messages are the same in every build, so a firmware without the feature still talks to any host.
