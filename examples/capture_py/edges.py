"""Reads the edges of the trigger input, a counted stream: what the device could not send shows up as a gap.

Run the simulated device first (`cargo run -p capture --example capture_sim`), then `python edges.py`, or
`python edges.py ws://ADDRESS:PORT/ww` for another address.
"""

import sys

import wire_weaver as ww


def main(url):
    dev = ww.connect(websocket_url=url)

    # --8<-- [start:edges]
    edges = dev.edges
    edges.open()
    dev.samples.open({"rate": 1_000_000, "trigger": 0})
    # input 0 is a counter's lowest bit: it changes at every one of the 100 samples
    dev.record(100)
    for _ in range(8):
        ev = edges.recv_event(timeout=1)
        print("edge", ev["pos"], "at sample", ev["value"]["at"]["index"], "rising" if ev["value"]["rising"] else "falling")
    # the device keeps no more than 8 edges per burst, the 91 others only counted; the next event says so
    dev.record(2)
    for _ in range(2):
        ev = edges.recv_event(timeout=1)
        if ev["kind"] == "gap":
            print("gap:", ev["units"], "edges lost at position", ev["at"], "because of the", ev["cause"])
        else:
            print("edge", ev["pos"], "at sample", ev["value"]["at"]["index"])
    # --8<-- [end:edges]
    dev.disconnect()


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "ws://127.0.0.1:8082/ww")
