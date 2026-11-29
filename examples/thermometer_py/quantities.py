"""Quantities from Python without a device: made from text, read apart, converted and requantized.

Run it with `python quantities.py`.
"""

import wire_weaver as ww


def text():
    # --8<-- [start:text]
    q = ww.Quantity("3300 mV")
    print(q, float(q))
    print(q.value, q.prefix, q.symbol, q.dim)
    print(q.to_si())
    # a number alone needs its unit by name
    print(ww.Quantity("1.5", "Ratio"))
    # --8<-- [end:text]


def mars():
    # --8<-- [start:mars]
    burn = ww.Quantity("2", "Times<PoundForce, Second>")
    print(burn.convert("Times<Newton, Second>"))
    try:
        burn.convert("Times<PoundAvdp, Second>")
    except ValueError as e:
        print("refused:", e)
    # --8<-- [end:mars]


def requantize():
    # --8<-- [start:requantize]
    # mV to dV in an i8: the factor is 10⁻²
    factor = {"pow10": -4, "rest": None}  # exponents are written doubled
    print(ww.requantize(1250, factor, "i8", "nearest_even"))
    # the same factor kept for many values
    to_decivolts = ww.Requantizer(factor, "i8", "nearest_even", "saturate")
    print([to_decivolts.apply(v) for v in (1250, 1350, 20_000)])
    # --8<-- [end:requantize]


if __name__ == "__main__":
    text()
    mars()
    requantize()
