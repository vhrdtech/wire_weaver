"""The wire-format conformance matrix (TEST-23) for Python: every case of tests/conformance/corpus.json encoded and
decoded through the API model of tests/conformance_api, with the rules of the Rust runner (tests/conformance):
a case Python can't run carries a gap mark, a missing or stale mark fails. See docs/serdes/conformance.md.
"""

import json
from pathlib import Path

import pytest
import wire_weaver as ww

# the checkout this module is built from: its corpus and API crates
ROOT = Path(__file__).resolve().parents[3]
CORPUS = json.loads((ROOT / "tests" / "conformance" / "corpus.json").read_text())
CASES = CORPUS["cases"]


@pytest.fixture(scope="module")
def api():
    return ww.load_api(str(ROOT / "tests" / "conformance_api"), "Conformance")


# floats JSON can't hold, as the corpus writes them (NUM-19)
FLOATS = {"NaN": float("nan"), "inf": float("inf"), "-inf": float("-inf")}


def floats(value):
    """`value` with the strings "NaN", "inf" and "-inf" as the floats they stand for."""
    if isinstance(value, str):
        return FLOATS.get(value, value)
    if isinstance(value, list):
        return [floats(v) for v in value]
    if isinstance(value, dict):
        return {k: floats(v) for k, v in value.items()}
    return value


def expected(case):
    """The corpus value as Python gives it: integers beyond 64 bits are strings in the corpus, and so are the floats
    JSON can't hold."""
    value = case.get("value")
    if case["type"] in ("u128", "i128") and isinstance(value, str):
        return int(value)
    return floats(value)


def plain(value):
    """A decoded value in the corpus form: tuples as lists, bytes kept for `same`, a `ww.Quantity` as the struct it is on the wire
    (prefix and the stored number; a `Fixed` only the stored number; a `Coded` its code; a `Point` (CLT-65) its one
    field, `coord`, the `Fixed` it wraps)."""
    if isinstance(value, ww.Quantity):
        if value.code is not None:
            return {"raw": value.code}
        if value.origin is not None:
            return {"coord": {"value": value.value}}
        if value.fixed:
            return {"value": value.value}
        if value.prefix == "Unknown":
            prefix = f"<unknown {value.prefix_param}>"
        elif value.prefix_param is None:
            prefix = value.prefix
        else:
            prefix = {value.prefix: value.prefix_param}
        return {"prefix": prefix, "value": {value.storage: value.value}}
    if isinstance(value, (bytes, bytearray)):
        return bytes(value)
    if isinstance(value, (set, frozenset)):
        return set(value)
    if isinstance(value, (tuple, list)):
        return [plain(v) for v in value]
    if isinstance(value, dict):
        return {k: plain(v) for k, v in value.items()}
    return value


def same(a, b):
    """Equal and of the same kind: True is not 1, 1.0 is not 1. Decoded bytes `a` match either corpus form of bytes:
    a list of ints (a `Vec<u8>`) or a lowercase hex string (a `RawUnsized`), as `ww_json` writes them."""
    if isinstance(a, bytes):
        return a.hex() == b if isinstance(b, str) else same(list(a), b)
    if isinstance(a, set):
        # a set of enum variants (INT-27), a list of names in the corpus
        return isinstance(b, list) and a == set(b)
    if type(a) is not type(b):
        return False
    if isinstance(a, list):
        return len(a) == len(b) and all(same(x, y) for x, y in zip(a, b))
    if isinstance(a, dict):
        return a.keys() == b.keys() and all(same(a[k], b[k]) for k in a)
    if isinstance(a, float) and a != a:
        return b != b  # NaN equals nothing, also itself
    return a == b


def golden(case):
    return bytes.fromhex("".join(case.get("bytes", "").split()))


def attempt(api, case):
    """None when Python has no form for the case's type, else (ok, message)."""
    try:
        node = api[case["type"]]
    except Exception:
        return None
    direction = case.get("direction", "both")
    data = golden(case)
    if hasattr(node, "encode_args"):
        # a method's arguments (EVO-22): the value is an object of arguments
        encode = lambda value: node.encode_args(**value)  # noqa: E731
        decode = node.decode_args
    else:
        encode, decode = node.encode, node.decode
    try:
        if direction in ("both", "reject_value"):
            try:
                encoded = encode(expected(case))
            except Exception as e:
                if direction == "reject_value":
                    return True, ""
                return False, f"encode failed: {e}"
            if direction == "reject_value":
                return False, f"encoded a value that must be rejected: {encoded.hex()}"
            if encoded != data:
                at = next((i for i, (x, y) in enumerate(zip(encoded, data)) if x != y), min(len(encoded), len(data)))
                return False, f"encode: bytes differ at byte {at}: got {encoded.hex()}, golden {data.hex()}"
        try:
            decoded = decode(data)
        except Exception as e:
            if direction == "reject":
                return True, ""
            return False, f"decode failed: {e}"
        if direction == "reject":
            return False, f"decoded bytes that must be rejected: {decoded!r}"
        if not same(plain(decoded), expected(case)):
            return False, f"decode: decoded {decoded!r}, expected {expected(case)!r}"
        # a codec's code (LVL-6): the linear number it means, as the codec's definition in the model decodes it
        if "decoded" in case and decoded.value != case["decoded"]:
            return False, f"decode: the code means {decoded.value!r}, expected {case['decoded']!r}"
        # a codec with a transfer curve (STD-112): the light its code means, exactly where it is a rational
        if "decoded" in case and decoded.light_exact != case.get("light"):
            return False, f"decode: the code means the light {decoded.light_exact!r}, expected {case.get('light')!r}"
        return True, ""
    except Exception as e:  # anything else is a failure of this consumer, with its message
        return False, f"{type(e).__name__}: {e}"


@pytest.mark.parametrize("case", CASES, ids=[c["name"] for c in CASES])
def test_case(api, case):
    gap = case.get("gaps", {}).get("python")
    result = attempt(api, case)
    if gap is not None:
        assert result is None or not result[0], f"passes now: remove its gap mark ({gap}) and close what it names"
    else:
        assert result is not None, "can't be run: give it a gap mark with the reason"
        ok, message = result
        assert ok, message


RAW = {"InUse": {"by": {"Typed": bytes([0x10, 0x03])}}}


@pytest.mark.parametrize("by", [b"\x10\x03", bytearray(b"\x10\x03"), "1003", "10 03", [0x10, 0x03]])
def test_raw_unsized_input(api, by):
    """A `RawUnsized` value (a typed common-error detail) is written from `bytes`, a `bytearray`, a hex `str` as
    the corpus has it and a list of ints, and read back as `bytes`."""
    node = api["common_raw"]
    data = node.encode({"InUse": {"by": {"Typed": by}}})
    assert data == golden(next(c for c in CASES if c["name"] == "common.detail.raw"))
    assert node.decode(data) == RAW


@pytest.mark.parametrize("by, error", [("10x3", ValueError), ([256], OverflowError), (3, TypeError)])
def test_raw_unsized_refused(api, by, error):
    """Not bytes: odd or non-hex text, an int beyond a byte, a lone number."""
    with pytest.raises(error):
        api["common_raw"].encode({"InUse": {"by": {"Typed": by}}})


@pytest.mark.parametrize("value, error", [("", ValueError), ("ab", ValueError), ("a\u0301", ValueError), (97, TypeError)])
def test_char_refused(api, value, error):
    """A `char` is a `str` of exactly one character: an empty or longer one, or no `str` at all, is refused."""
    with pytest.raises(error):
        api["char"].encode(value)


@pytest.mark.parametrize("value", [{"A", "C"}, frozenset({"A", "C"}), ["C", "A"], ("A", "C", "A")])
def test_enum_set_input(api, value):
    """A set of enum variants is written from any iterable of variant names and read back as a `set`."""
    node = api["channels"]
    data = node.encode(value)
    assert node.decode(data) == {"A", "C"}


def test_enum_set_unknown_bit(api):
    """A bit no variant has, from a newer writer, is named as a newer enum variant is, and written back."""
    node = api["channels"]
    data = node.encode({"A", "<unknown 5>"})
    assert node.decode(data) == {"A", "<unknown 5>"}


@pytest.mark.parametrize("value, error", [({"E"}, ValueError), ({"a"}, ValueError), ("A", TypeError), ({1}, TypeError), (3, TypeError)])
def test_enum_set_refused(api, value, error):
    """A name the enum doesn't have is a `ValueError`, as for an enum; a `str`, a number or a set of numbers is no
    set of names."""
    with pytest.raises(error):
        api["channels"].encode(value)


REQUANTIZE = CORPUS.get("requantize", [])


def number(j):
    """A corpus number: integers beyond 64 bits are strings."""
    return int(j) if isinstance(j, str) else j


def convert(api, case):
    """(ok, message) of `ww.requantize` on the case, the factor as the dynamic client has it: the corpus form
    encoded through the API model's `magnitude` property, those bytes the Magnitude."""
    try:
        factor = api["magnitude"].encode(case["factor"])
        got = ww.requantize(number(case["value"]), factor, case["to"], case["rounding"], case["overflow"])
    except Exception as e:
        return False, f"{type(e).__name__}: {e}"
    want = number(case["result"])
    if same(got, want):
        return True, ""
    return False, f"gave {got!r}, expected {want!r}"


@pytest.mark.parametrize("case", REQUANTIZE, ids=[c["name"] for c in REQUANTIZE])
def test_requantize(api, case):
    """A stored number converted to another scale and storage (STD-63) by `ww.requantize`, with the gap rules of
    the cases above."""
    gap = case.get("gaps", {}).get("python")
    ok, message = convert(api, case)
    if gap is not None:
        assert not ok, f"passes now: remove its gap mark ({gap}) and close what it names"
    else:
        assert ok, message
