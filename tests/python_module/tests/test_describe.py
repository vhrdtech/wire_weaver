"""An API as data (TOOL-47), enough for a generator of `.pyi` stubs: `stub()` below is one."""

import ast
import json

import pytest
import wire_weaver as ww

from server import ROOT


def by_name(items):
    return {i["name"]: i for i in items}


@pytest.fixture(scope="module")
def api():
    return ww.load_api(str(ROOT / "tests" / "local_socket_api"), "ScopeApi").describe()


def test_plain_data(api):
    assert json.loads(json.dumps(api)) == api
    assert api["trait"] == "ScopeApi"
    assert api["doc"] == "An oscilloscope for the tests."


def test_method(api):
    items = by_name(api["items"])
    amplify = items["amplify"]
    assert amplify["kind"] == "method"
    assert amplify["doc"] == "`input` times `gain`"
    assert amplify["effects"] == ["read"]
    volts, gain = amplify["args"]
    assert (volts["name"], volts["default"]) == ("input", None)
    assert volts["type"]["kind"] == "quantity"
    assert volts["type"]["unit"] == "V"
    assert volts["type"]["unit_name"] == "Volt"
    assert volts["type"]["symbol"] == "mV"
    assert volts["type"]["storage"] == "i32"
    assert (gain["name"], gain["default"], gain["type"]["kind"]) == ("gain", "2", "int")
    assert amplify["returns"]["unit"] == "V"
    arm = items["arm"]
    assert arm["effects"] == ["edit"]
    assert arm["returns"]["ref"] == "Shot"
    assert arm["error"]["ref"] == "ScopeError"
    assert items["hang"]["returns"] is None


def test_properties_streams_sinks(api):
    items = by_name(api["items"])
    timebase = items["timebase"]
    assert (timebase["access"], timebase["observe"]) == ("rw", False)
    assert (timebase["type"]["min"], timebase["type"]["max"]) == (1, 1000000)
    assert items["level"]["observe"]
    assert items["log"]["access"] == "ro"
    assert items["log"]["type"]["kind"] == "list"
    assert items["input"]["array"]
    assert items["shots"]["delivery"] == "plain"
    assert items["history"]["delivery"] == "counted"
    assert items["record"]["delivery"] == "reliable"
    assert items["record"]["args"][0]["type"]["unit_name"] == "Item"
    assert items["samples"]["batched"] == "timed"
    assert items["shots"]["batched"] is None
    assert items["notes"]["credit"] is False
    assert items["waveform"]["credit"] is True
    assert items["waveform"]["type"]["kind"] == "bytes"


def test_levels(api):
    items = by_name(api["items"])
    channel = items["channel"]
    assert (channel["kind"], channel["array"], channel["trait"]) == ("level", True, "ChannelApi")
    assert by_name(channel["items"])["scale"]["error"]["ref"] == "ScopeError"
    assert by_name(items["trigger"]["items"])["edge"]["type"]["ref"] == "Edge"


def test_types(api):
    types = api["types"]
    edge = types["Edge"]
    assert (edge["kind"], edge["crate"], edge["doc"]) == ("enum", "local_socket_api", "An edge of a signal.")
    assert [(v["name"], v["form"]) for v in edge["variants"]] == [("Rising", "unit"), ("Falling", "unit")]
    note = types["Note"]
    assert [f["name"] for f in note["fields"]] == ["text", "shot"]
    assert note["fields"][1]["type"]["kind"] == "option"
    assert note["fields"][1]["type"]["item"]["ref"] == "Shot"
    over = types["ScopeError"]["variants"][1]
    assert (over["name"], over["form"]) == ("OverRange", "named")
    assert over["fields"][0]["type"]["unit"] == "V"


def test_device_and_level(scope, api):
    """A connected program describes itself the same, and a level describes its own part."""
    assert by_name(scope.describe()["items"]) == by_name(api["items"])
    trigger = scope.trigger.describe()
    assert trigger["trait"] == "TriggerApi"
    assert list(trigger["types"]) == ["Edge"]


@pytest.mark.parametrize("crate", ["serve_trait_levels_api", "conformance_api", "quantities_api", "mounts_api"])
def test_other_apis(crate):
    """Every type and item the test APIs have comes out as data, no reference without its definition."""
    path = str(ROOT / "tests" / crate)
    roots = {"serve_trait_levels_api": "PlantApi", "conformance_api": "Conformance"}
    api = (ww.load_api(path, roots[crate]) if crate in roots else ww.load_api(path)).describe()
    json.dumps(api)

    def refs(node):
        if isinstance(node, dict):
            if isinstance(node.get("ref"), str):
                yield node["ref"]
            node = list(node.values())
        if isinstance(node, list):
            for child in node:
                yield from refs(child)

    assert set(refs(api)) <= set(api["types"])


def test_keys():
    api = ww.load_api(str(ROOT / "tests" / "serve_trait_levels_api"), "PlantApi").describe()
    keys = [i for i in api["items"] if i["kind"] == "keys"]
    assert [(k["of"], k["key"]["ref"]) for k in keys] == [("unit", "Tag")]


PLAIN = {"bool": "bool", "int": "int", "float": "float", "str": "str", "char": "str", "bytes": "bytes"}


def annotation(ty, types):
    """The Python type of a value of `ty`."""
    match ty["kind"]:
        case kind if kind in PLAIN:
            return PLAIN[kind]
        case "quantity":
            return "Quantity"
        case "list":
            return f"list[{annotation(ty['item'], types)}]"
        case "option":
            return f"{annotation(ty['item'], types)} | None"
        case "ref":
            ty = types[ty["ref"]]
            if ty["kind"] == "enum" and all(v["form"] == "unit" for v in ty["variants"]):
                return f"Literal[{', '.join(repr(v['name']) for v in ty['variants'])}]"
            if ty["kind"] == "struct" and ty["form"] == "tuple" and len(ty["fields"]) == 1:
                return annotation(ty["fields"][0]["type"], types)
            return "dict[str, Any]"
    return "Any"


def stub(level, types):
    """A class with the methods of `level`."""
    lines = [f"class {level['trait']}:"]
    for item in level["items"]:
        if item["kind"] != "method":
            continue
        args = ["self"]
        for arg in item["args"]:
            default = "" if arg["default"] is None else " = ..."
            args.append(f"{arg['name']}: {annotation(arg['type'], types)}{default}")
        returns = "None" if item["returns"] is None else annotation(item["returns"], types)
        lines.append(f"    def {item['name']}({', '.join(args)}) -> {returns}:")
        lines.append(f"        {item['doc']!r}")
    return "\n".join(lines)


def test_stub(api):
    text = stub(api, api["types"])
    ast.parse(text)
    assert "def amplify(self, input: Quantity, gain: int = ...) -> Quantity:" in text
    assert "def arm(self, level: Quantity) -> int:" in text
    assert "def hang(self) -> None:" in text
