---
level: advanced
---

# Python and notebooks

The `wire_weaver` Python package carries the [[hub]] [[client]] and the hub itself. A Python script thus shares a
device the same way a Rust program does, with no separate `ww` install. This chapter connects to the shared bench from
Python, reads a bus another program holds, and lists the [[claims|claim]] through the hub's own API. It builds on
[Reaching devices through the hub](hub_reaching.md).

## Connecting by key

`connect()` takes `hub_device`, a [[device key]] straight through the [[hub]], in addition to the usual filters. The
monitor in [`examples/shared_bench_py/monitor.py`] connects to the bench with the device key that `shared_bench_sim`
printed:

```python
--8<-- "examples/shared_bench_py/monitor.py:connect"
```

A plain `connect(vid_pid=...)` follows `WW_HUB` and `WW_HUB_OPENS` as a Rust [[client]] does
([When `connect()` goes through the hub](hub_reaching.md#when-connect-goes-through-the-hub)). Reads work as on a
device connected directly. A quantity's `.value` is its bare number:

```python
--8<-- "examples/shared_bench_py/monitor.py:read"
```

## A refused call

While the sweep holds its [[claim]] on bus 0, the [[hub]] refuses the monitor's send there. Python raises a
`RemoteError` whose `.common` holds the [[common error]], here `InUse` with the holder's name. Bus 1 is not claimed, so
a send there goes through:

```python
--8<-- "examples/shared_bench_py/monitor.py:in_use"
```

## The hub's own API

`wire_weaver.hub()` is a [[client]] of the [[hub]]'s API, `ww_hub_api`, through the [[dynamic client]]. It starts a
hub when none runs. It needs no [[API crate]] on disk, since the hub answers an [[introspection]] [[request]] as any
device does:

```python
--8<-- "examples/shared_bench_py/monitor.py:claims"
```

`hub().info`, `hub().registry.devices()` and `hub().registry.clients()` read the rest of the API, and
`for e in hub().registry.events: ...` follows the registry's changes, since a [[stream]] of the hub's API is a
stream like any device's. With the sweep holding bus 0, the monitor prints:

```console
--8<-- "docs/generated/shared_bench/monitor_py.txt"
```

The holder is `sweep` here: the test that writes this output runs the sweep as a thread of a program of that name.

## Who starts the hub

`python -m wire_weaver.hub` serves the [[hub]]. When imported, the package registers it as a hub a [[client]] may
start. `ensure_running` then finds it as it finds a Rust program that calls `ww_hub::main_if_hub()`. Among all the
hubs it finds, `ww` on `PATH` included, it starts the newest.

Run by hand without `WW_HUB_SERVE`, `python -m wire_weaver.hub` refuses and says so: it is meant to be started by the
client library. `ww hub serve` is the command for a hub in the foreground.

## Notebooks

Notebooks gain the most from the [[hub]]. Two things make that so:

- `connect()` sets the kind in the [[client meta]] to `Notebook`. A program that holds the device directly then
  [hands it to the hub](hub_handover.md#polite-handover) when the notebook asks for it.
- A kernel restart is one Python process exiting and another taking its place. The new process reconnects through the
  hub in the time of a [[local socket]] round trip, not a USB enumeration. The device keeps its state.

Two notebooks, or a notebook and the `ww` command line tool, share a board the same way.

## Limits

A [[claim]] belongs to one [[client]] instance: the instance id of a [[client meta]]
([Who connects](hub_captures.md#who-connects-client-meta)). In Python, `hub()` and `connect()` each make a client meta
of their own. A claim taken through `hub()` thus doesn't cover the same script's device [[connection]]. Until they
can share one, a Python script can read and list claims, but a claim it takes refuses its own calls too.

## Where to go next

- [Device tunnels](hub_tunnels.md): what the [[hub]] does with a notebook's [[connection]] to a device.
- [Claims](hub_claims.md): what the sweep's [[claim]] refuses and what it leaves open.
- [Handover](hub_handover.md): what happens to a notebook's connection when the hub restarts.
