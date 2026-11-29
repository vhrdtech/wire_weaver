"""Closes a recording halfway and resumes it from the saved cursor: what the device kept comes back.

Run the simulated device first (`cargo run -p capture --example capture_sim`), then `python resume.py`, or
`python resume.py ws://ADDRESS:PORT/ww` for another address.
"""

import sys

import wire_weaver as ww


def main(url):
    dev = ww.connect(websocket_url=url)
    samples = dev.samples
    samples.open({"rate": 1_000_000, "trigger": 0}, ack="explicit")

    # --8<-- [start:close]
    dev.record(64)
    ev = samples.recv_event(timeout=1)
    samples.ack(ev["pos"] + ev["units"])
    saved = samples.cursor
    print("saved cursor:", saved)
    samples.close()
    # --8<-- [end:close]

    # --8<-- [start:resume]
    # nobody listens now, the device keeps these in its store
    dev.record(128)
    samples.open(cursor=saved, ack="explicit")
    total = 0
    runs = set()
    while total < 128:
        ev = samples.recv_event(timeout=1)
        if ev["kind"] == "item":
            total += ev["units"]
            runs.add(ev["run"])
            samples.ack(ev["pos"] + ev["units"])
        elif ev["kind"] == "resumed":
            print("resumed in session", ev["session"])
    print("got", total, "samples after the cursor")
    # --8<-- [end:resume]
    samples.close()
    dev.disconnect()


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "ws://127.0.0.1:8082/ww")
