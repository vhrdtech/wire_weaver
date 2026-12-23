"""Quantities of two extension modules in one script (TOOL-48): two classes, one arithmetic."""

import operator

import pytest
import scope_native
import wire_weaver as ww
from scope_native import Quantity as S
from scope_native import Scope

W = ww.Quantity

BOTH_WAYS = pytest.mark.parametrize("a, b", [(S, W), (W, S)], ids=["native-wheel", "wheel-native"])


def test_two_classes():
    assert S is not W


@BOTH_WAYS
def test_arithmetic(a, b):
    assert a("3 V") + b("300 mV") == a("3300 mV")
    assert a("3 V") - b("300 mV") == b("2.7 V")
    assert str(a("2 V") * b("3 A")) == "6 W"
    assert str(a("6 V") / b("3 A")) == "2 Ω"
    # whole numbers stay whole
    total = a("3 V") + b("300 mV")
    assert (total.value, total.prefix, total.unit) == (3300, "Milli", "Volt")
    assert type(total) is a, "the class of the left one"
    assert type(sum([b("1 V"), a("1 V")])) is b


@BOTH_WAYS
def test_equality_order_and_hash(a, b):
    for text in ("3300 mV", "3.3 V", "0.1 s", "4 KiB", "50 %", "0 A"):
        assert a(text) == b(text) and not a(text) != b(text), text
        assert hash(a(text)) == hash(b(text)), text
    assert len({a("1 V"), b("1000 mV"), b("1 A")}) == 2
    assert a("999 mV") < b("1 V") <= a("1000 mV")
    assert a("1 V") != b("1 A")
    assert a("1 V") != "1 V"


@BOTH_WAYS
@pytest.mark.parametrize("op", [operator.add, operator.sub, operator.lt])
def test_other_units_name_both(a, b, op):
    with pytest.raises(ValueError, match="(?s)V.*A"):
        op(a("1 V"), b("1 A"))


@BOTH_WAYS
def test_no_quantity_stays_refused(a, b):
    with pytest.raises(TypeError):
        a("1 V") + 1
    with pytest.raises(TypeError):
        a("1 V") * "2"


@BOTH_WAYS
def test_convert_to_the_others_unit(a, b):
    assert a("90 °").convert(b("1 °")) == b("90 °")


def test_writing_the_others_quantity(server):
    scope = Scope(server.socket)
    scope.level = W("250 mV")
    assert scope.level == W("0.25 V")
    tree = scope.tree()
    tree.level.write(W("1 V"))
    assert tree.level.read() == W("1 V")
    with pytest.raises(ValueError):
        scope.level = W("1 A")

    dev = ww.connect(local_socket=str(server.socket))
    dev.level.write(S("2 V"))
    assert dev.level.read() == S("2 V")


def test_points_of_the_other(server):
    dev = ww.connect(local_socket=str(server.socket))
    dev.ambient.write({"coord": 20})
    wheel = dev.ambient.read()
    native = Scope(server.socket).tree().ambient.read()
    assert type(wheel) is W and type(native) is S
    assert wheel == native and hash(wheel) == hash(native)
    assert wheel - native == S("0 K")
    warmer = wheel + S("5 K")
    dev.ambient.write(native + W("5 K"))
    assert dev.ambient.read() == warmer
    with pytest.raises(ValueError):
        wheel + native
