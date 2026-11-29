"""A monitor of the shared bench from Python, through the ww hub: reads bus 0 while another program holds it, sends
on bus 1, and lists the claims on the device.

Run the simulated fixture first (`cargo run -p shared_bench --example shared_bench_sim`), then
`python monitor.py KEY` with the key it prints.
"""

import sys

import wire_weaver as ww


def main(key):
    # --8<-- [start:connect]
    dev = ww.connect(hub_device=key)
    # --8<-- [end:connect]

    # --8<-- [start:read]
    bus = dev.bus[0]
    print("bus 0 bitrate:", bus.bitrate.read())
    print("bus 0 frames sent:", bus.sent().value)
    # --8<-- [end:read]

    # --8<-- [start:in_use]
    try:
        bus.send(0x100)
    except ww.RemoteError as e:
        print("bus 0 send refused:", next(iter(e.common)))
    print("bus 1 frames sent:", dev.bus[1].send(0x100).value)
    # --8<-- [end:in_use]

    # --8<-- [start:claims]
    hub = ww.hub()
    for claim in hub.claims.claims(key):
        print(f"claim on {claim['label']}: {claim['purpose']} by {claim['holder']['program']}")
    # --8<-- [end:claims]


if __name__ == "__main__":
    main(sys.argv[1])
