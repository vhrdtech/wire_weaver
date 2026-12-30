"""Keeps an output of the bench supply on for as long as this script runs. The script holds the channel, so the
device switches the output off by itself when the script is gone. Kill it to see that.

Run the simulated device first (`cargo run -p bench_supply --example bench_supply_sim -- --holds`), then
`python hold.py`, or `python hold.py ws://ADDRESS:PORT/ww` for another address.
"""

import sys
import time

import wire_weaver as ww


def set_limits(channel):
    channel.voltage_limit.write(5_000)
    channel.current_limit.write(1_000)


def soak(channel, rounds):
    # --8<-- [start:feed]
    with channel.hold("soak test", time=10, auto_feed=False) as hold:
        channel.set_output(True)
        for _ in range(rounds):
            print(channel.measured.read()["voltage"])
            hold.feed()
            time.sleep(0.5)
    # --8<-- [end:feed]


def main(url):
    dev = ww.connect(websocket_url=url)
    channel = dev.channel[0]
    set_limits(channel)
    # --8<-- [start:hold]
    with channel.hold("soak test"):
        channel.set_output(True)
        print("output on, Enter ends the hold", flush=True)
        input()
    # --8<-- [end:hold]
    dev.disconnect()


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "ws://127.0.0.1:8081/ww")
