"""Observes every measurement of the target's supply voltage, not only the latest one.

Run the simulated device first (`cargo run -p capture --example capture_sim`), then `python observe_vio.py`, or
`python observe_vio.py ws://ADDRESS:PORT/ww` for another address.
"""

import sys

import wire_weaver as ww


def main(url):
    dev = ww.connect(websocket_url=url)
    dev.samples.open({"rate": 1_000_000, "trigger": 0})

    # --8<-- [start:observe]
    print("observable:", list(dev.api.observable_properties()))
    # every measurement, in updates at most 5 ms old
    with dev.api.observe({"vio": {"samples": 5}}) as obs:
        dev.record(130)
        update = obs.recv(timeout=1)
        t0 = update["samples"]["vio"][0][0]
        for t, vio in update["samples"]["vio"]:
            print(f"+{round((t - t0) * 1e6)} us: {vio}")
        # --8<-- [end:observe]

        # --8<-- [start:columns]
        dev.record(130)
        columns = obs.recv_batch(timeout=1)["batches"]["vio"]
        print(sorted(columns), {k: len(v) for k, v in columns.items()})
        # --8<-- [end:columns]
    dev.disconnect()


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "ws://127.0.0.1:8082/ww")
