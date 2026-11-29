"""Records a burst from the logic analyzer and acknowledges each block once it is safe.

Run the simulated device first (`cargo run -p capture --example capture_sim`), then `python record.py`, or
`python record.py ws://ADDRESS:PORT/ww` for another address.
"""

import sys

import wire_weaver as ww


def main(url):
    dev = ww.connect(websocket_url=url)

    # --8<-- [start:record]
    samples = dev.samples
    # the stream function's argument is its config; the answer is what the device recorded at
    actual = samples.open({"rate": 10_000_000, "trigger": 0}, ack="explicit")
    print("rate:", actual["rate"])
    dev.record(300)

    received = 0
    t_first = None
    while received < 300:
        ev = samples.recv_event(timeout=1)
        if ev["kind"] != "item":
            continue
        t_first = ev["t"] if t_first is None else t_first
        # a block of up to 64 samples, one byte each: the first one's position and device time
        print(f'block at {ev["pos"]}: {ev["units"]} samples, +{round((ev["t"] - t_first) * 1e6)} us')
        received += ev["units"]
        # the device may free the block now
        samples.ack(ev["pos"] + ev["units"])
    # --8<-- [end:record]

    # --8<-- [start:stats]
    print("cursor:", samples.cursor)
    print("received:", samples.stats["received"], "lost:", samples.stats["lost_device"])
    # --8<-- [end:stats]
    samples.close()
    dev.disconnect()


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "ws://127.0.0.1:8082/ww")
