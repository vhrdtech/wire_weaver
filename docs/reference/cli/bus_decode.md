---
level: advanced
---

# `ww bus-decode` { #ww-bus-decode }

`ww bus-decode` shows what the nodes of a CAN bus say to each other with [Chorus](../../api/chorus.md). It reads a
capture of the bus and prints one line for each message: when it was sent, by whom, to whom, and what it says. It needs
no device, so it also reads a capture from another computer.

Record the bus with `candump -L` of the Linux `can-utils`, and give the bus API:

```sh
candump -L can0 > bus.log
ww bus-decode bus.log --crate robot_bus_api
candump -L can0 | ww bus-decode - --crate robot_bus_api     # live
```

This is a host that gives the three joints of a leg a torque each, applies them, and asks for their angles:

```text
--8<-- "docs/generated/chorus/decoded.txt"
```

## Where the names come from

The bus API names the roles, their items, the groups and the sync points, and it has the types of the values. It comes
from the crate that defines the `#[chorus_bus]` trait (`--crate PATH`, with `--trait NAME` when the crate has more than
one), or from a saved bundle (`--bundle FILE`, see [`ww api save`](api.md#ww-api-save)). `ww` knows the
[discovery roles](../../api/chorus.md#discovery-roles) itself.

Without the bus API, a group shows as its number, an item as `#1`, and a value as bytes.

A reply holds only the number of its request. `ww` remembers the last 1024 requests, so that a reply shows the item it is
about. A reply whose request is not in the capture shows as bytes.

## What else is on the bus

Nothing in the capture stops the command. These show in their place:

| Line | What happened |
|---|---|
| `frames lost before this one` | The sender's frame counter jumped. The capture or the bus lost frames, or the sender started again. |
| `broken message` | A message of several frames that cannot be put together, with the reason. |
| `repeated frame dropped` | A frame came twice, as [CAN allows](../../transport/can.md). |
| `client-server message`, `link message` | Traffic of a [[link session]] with one node. Its content is not decoded. |
| `foreign frame` | A frame of another protocol, with its identifier and bytes. |
| `error frame` | An error that the CAN interface reports. |
| `line 12: ...` | A line of the file that is no frame. |

```text title="ww bus-decode --help"
--8<-- "docs/generated/cli/bus_decode.txt"
```
