"""APIs mounted in a slot (TOOL-49), against a TV in another process whose `hub` slot takes a module at run time."""

import json

import pytest
import wire_weaver as ww

Q = ww.Quantity


def by_name(items):
    return {i["name"]: i for i in items}


def test_an_empty_slot(tv):
    assert tv.hub.presence.read() == "Absent"
    for name in ("lamp", "api"):
        with pytest.raises(ww.SlotEmpty, match="nothing is mounted at 'hub'"):
            getattr(tv.hub, name)
    # not a KeyError: the name may be right
    with pytest.raises(ww.SlotEmpty):
        tv.hub["lamp"]
    assert issubclass(ww.SlotEmpty, ww.WireWeaverError)
    # the TV's own items still answer
    tv.mute()


def test_calls_and_reads(tv, tv_server):
    tv_server.tell("load hub")
    assert "Up" in tv.hub.presence.read()
    assert tv.hub.add(2, b=3) == 5
    lamp = tv.hub.lamp
    assert lamp.path == "hub.lamp"
    assert lamp.toggle() is True
    assert lamp.on.read() is True
    # `api` is the mounted root, and may be left out
    assert tv.hub.api.lamp.toggle() is False
    assert tv.hub["lamp"]["on"].read() is False
    with pytest.raises(AttributeError, match="no resource 'radio'"):
        tv.hub.radio
    with pytest.raises(KeyError, match="no resource 'radio'"):
        tv.hub["radio"]


def test_writes(tv, tv_server):
    tv_server.tell("load settings")
    tv.hub.duty.write(Q("42 %"))
    assert tv.hub.duty.read() == Q("42 %")
    tv.hub.start.write(True)
    with pytest.raises(ValueError):
        tv.hub.duty.write(Q("101 %"))


def test_a_stream(tv, tv_server):
    tv_server.tell("load hub")
    with tv.hub.ticks as ticks:
        for n in (7, 8):
            tv_server.tell(f"tick {n}")
            assert ticks.recv(timeout=20) == bytes([n])
        # it ends with its module
        tv_server.tell("unload")
        assert list(ticks) == []
    tv_server.tell("load hub")
    with tv.hub.ticks as ticks:
        tv_server.tell("tick 9")
        assert ticks.recv(timeout=20) == b"\x09"


def test_observing(tv, tv_server):
    tv_server.tell("load hub")
    with tv.hub.lamp.observe() as lamp:
        assert lamp.recv(timeout=20)["values"] == {"on": False}
        tv.hub.lamp.toggle()
        assert lamp.recv(timeout=20)["values"] == {"on": True}


def test_an_unloaded_module(tv, tv_server):
    tv_server.tell("load hub")
    lamp, ticks = tv.hub.lamp, tv.hub.ticks
    tv_server.tell("unload")
    for use in (lamp.toggle, lamp.on.read, ticks.open):
        with pytest.raises(ww.SlotEmpty, match="nothing is mounted there"):
            use()
    # the same API again: what the script holds works on
    tv_server.tell("load hub")
    assert lamp.toggle() is True


def test_a_reload_with_another_api(tv, tv_server):
    tv_server.tell("load hub")
    slot, toggle = tv.hub, tv.hub.lamp.toggle
    assert toggle() is True
    tv_server.tell("load settings")
    # the slot follows, a resource of the old API is refused and nothing is sent for it
    assert slot.duty.read() == Q("0 %")
    assert issubclass(ww.SlotChanged, ww.WireWeaverError)
    with pytest.raises(ww.SlotChanged, match="'hub.lamp.toggle' belongs to an API that was replaced"):
        toggle()
    with pytest.raises(AttributeError):
        slot.lamp
    tv_server.tell("load hub")
    assert slot.lamp.toggle() is True
    assert toggle() is False


def test_a_reload_while_a_call_is_on_its_way(tv, tv_server):
    tv_server.tell("load hub")
    toggle = tv.hub.lamp.toggle
    tv_server.tell("overtake settings")
    # the device refuses it: the module it was for is gone, and the one there now never sees it
    with pytest.raises(ww.SlotChanged, match="nothing was done"):
        toggle()
    assert tv.hub.duty.read() == Q("0 %")


def test_a_slot_in_a_mounted_api(tv, tv_server):
    tv_server.tell("load tv")
    tv.hub.mute()
    # the outer slot's `presence`, then the inner's
    assert "Up" in tv.hub.presence.read()
    assert tv.hub.hub.presence.read() == "Absent"
    with pytest.raises(ww.SlotEmpty, match="'hub.hub'"):
        tv.hub.hub.lamp


def test_arming_in_a_slot(tv, tv_server):
    tv_server.tell("load rig")
    motor = tv.hub.motor
    with motor.arm("bench") as armed:
        assert armed.time == 3600.0
        armed.ping()
        motor.enabled.write(True)
        assert motor.arming.state.read()["Armed"]["by"] == "bench"
    last = motor.arming.state.read()["Ended"]
    assert (last["end"]["why"], last["by"]) == ("Closed", "bench")


def test_an_unload_while_armed_is_a_loss(tv, tv_server):
    tv_server.tell("load rig")
    motor = tv.hub.motor
    armed = motor.arm("bench", auto_ping=False)
    tv_server.tell("unload")
    # an empty slot says nothing about the arming, whose time is an hour
    with pytest.raises(ww.SlotEmpty):
        armed.ping()
    # the module that comes back knows of no program
    tv_server.tell("load rig")
    with pytest.raises(ww.ArmingLost, match="the arming of motor was lost") as e:
        armed.ping()
    assert e.value.why == "unknown_id"
    with pytest.raises(ww.ArmingLost):
        motor.enabled.write(True)
    with motor.arm("bench"):
        motor.enabled.write(True)


def test_a_hold_in_an_empty_slot_says_so(tv, tv_server):
    tv_server.tell("load rig")
    motor = tv.hub.motor
    tv_server.tell("unload")
    with pytest.raises(ww.SlotEmpty):
        motor.hold("bench")


def test_slots_by_name_and_index(tv):
    assert tv.ext.valid_indices() == [0]
    with pytest.raises(ww.SlotEmpty, match=r"'ext\[0\]'"):
        tv.ext[0].mute
    with pytest.raises(KeyError):
        tv.ext["adwatch"]


def test_the_tree(tv, tv_server):
    assert "mount hub: hub_api (empty)" in repr(tv)
    assert "api: nothing is mounted" in repr(tv.hub)
    assert dir(tv.hub) == ["presence"]
    tv_server.tell("load hub")
    assert "mount hub: hub_api (mounted: mount_backend_api@" in repr(tv)
    tree = repr(tv.hub).splitlines()
    assert "  api: Hub" in tree
    assert "    add(a: u32, b: u32) -> u32" in [line.split("  #")[0] for line in tree]
    assert {"presence", "api", "add", "lamp", "ticks"} <= set(dir(tv.hub))


def test_describe(tv, tv_server):
    assert by_name(tv.describe()["items"])["hub"]["mounted"] is None
    tv_server.tell("load settings")
    api = tv.describe()
    assert json.loads(json.dumps(api)) == api
    items = by_name(api["items"])
    assert items["ext"]["mounted"] is None
    mounted = items["hub"]["mounted"]
    assert (mounted["crate"], mounted["trait"], mounted["path"]) == ("mount_model_api", "Settings", "hub")
    assert by_name(mounted["items"])["duty"]["access"] == "rw"
    assert tv.hub.describe()["mounted"] == mounted
    root = tv.hub.api.describe()
    assert root["items"] == mounted["items"]


def test_offline():
    from server import ROOT

    api = ww.load_api(str(ROOT / "tests" / "mounts_api"))
    assert by_name(api.describe()["items"])["hub"]["mounted"] is None
    assert "mount hub: hub_api" in repr(api)
    with pytest.raises(ww.WireWeaverError, match="loaded offline"):
        api.hub.lamp
