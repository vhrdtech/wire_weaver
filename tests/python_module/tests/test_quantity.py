"""Arithmetic, comparison and conversion of `ww.Quantity` (TOOL-46)."""

from fractions import Fraction

import numpy
import pytest
import wire_weaver as ww

Q = ww.Quantity


def test_sum_of_one_unit():
    assert Q("3 V") + Q("4 V") == Q("7 V")
    assert Q("3 V") + Q("300 mV") == Q("3300 mV")
    assert Q("3 V") - Q("300 mV") == Q("2700 mV")
    assert sum([Q("1 V"), Q("2 V")]) == Q("3 V")


def test_products():
    assert Q("2 V") * Q("3 A") == Q("6 W")
    assert (Q("2 V") * Q("3 A")).symbol == "W"
    assert Q("6 V") / Q("3 A") == Q("2 Ω")
    assert (Q("6 V") / Q("3 A")).unit == "Ohm"
    assert 1 / Q("10 ms") == Q("100 Hz")


def test_plain_numbers():
    assert Q("3300 mV") * 2 == 2 * Q("3300 mV") == Q("6600 mV")
    assert Q("3300 mV") / 2 == Q("1650 mV")
    assert -Q("3 V") == Q("-3 V")
    assert +Q("3 V") == Q("3 V")
    assert abs(Q("-3 V")) == Q("3 V")
    with pytest.raises(TypeError):
        Q("3 V") + 1


def test_other_unit_names_both():
    with pytest.raises(ValueError, match=r"(?s)Volt.*Ampere|Ampere.*Volt|\bV\b.*\bA\b"):
        Q("3 V") + Q("4 A")
    with pytest.raises(ValueError, match=r"(?s)Volt.*Ampere|\bV\b.*\bA\b"):
        Q("3 V") < Q("4 A")
    assert Q("3 V") != Q("3 A")
    with pytest.raises(ZeroDivisionError):
        Q("3 V") / Q("0 A")


def test_exact():
    """Integers stay integers: no float rounding on the way."""
    big = Q("9007199254740993 mV")
    assert (big + Q("0 mV")).value == 9007199254740993
    assert big != Q("9007199254740992 mV")


def test_equal_ones_hash_alike():
    assert Q("3300 mV") == Q("3.3 V")
    assert hash(Q("3300 mV")) == hash(Q("3.3 V"))
    assert len({Q("1 V"), Q("1000 mV"), Q("1 A")}) == 2


def test_order():
    assert Q("999 mV") < Q("1 V") <= Q("1000 mV")
    assert max(Q("1 V"), Q("2 mV")) == Q("1 V")


def test_float_only_without_a_unit():
    assert float(Q("1 V") / Q("2 V")) == 0.5
    assert float(Q("3300 mV") / Q("1 mV")) == 3300.0
    with pytest.raises(TypeError, match=r"write q\.number"):
        float(Q("3300 mV"))
    assert Q("3300 mV").number == 3.3


def test_numpy():
    """numpy multiplies a quantity element by element into an array of objects; no dtype carries a unit."""
    volts = numpy.array([1, 2]) * Q("1 V")
    assert volts.dtype == object
    assert list(volts) == [Q("1 V"), Q("2 V")]
    assert Q("1 V") * numpy.float64(0.5) == Q("500 mV")


def test_fraction_is_a_number():
    assert float(Q("3 V") * Fraction(1, 2) / Q("1 V")) == 1.5
