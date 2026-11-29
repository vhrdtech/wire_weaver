"""Works with the analyzer's API without a device: bytes of a call, bytes of a value, and a rescaled number.

Run it with `python offline.py`; it takes no address.
"""

from pathlib import Path

import wire_weaver as ww

API_CRATE = Path(__file__).resolve().parents[1] / "capture_api"


def main(_url=None):
    # --8<-- [start:offline]
    api = ww.load_api(str(API_CRATE), "Capture")
    # what record(300) puts on the wire: a u16 in two bytes
    print(api.record.encode_args(300).hex())
    # a threshold of 1650 mV
    print(api.threshold.encode(ww.Quantity("1650 mV")).hex())
    print(api.threshold.decode(bytes.fromhex("7206")))
    # --8<-- [end:offline]

    # --8<-- [start:requantize]
    # millivolts to volts, rounded to the nearest whole number
    print(ww.requantize(3295, {"pow10": -6, "rest": None}, "u8", "nearest_even"))
    # --8<-- [end:requantize]


if __name__ == "__main__":
    main()
