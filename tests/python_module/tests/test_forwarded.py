"""An API that another program serves behind a slot (TOOL-49): the box in front forwards every request to it."""

import pytest
import wire_weaver as ww


def wait_for(box, crate):
    """Until the box says that the slot has the API of `crate`, or `Absent`."""
    with box.hub.observe() as slot:
        while crate not in str(slot.recv(timeout=20)["values"]["presence"]):
            pass


def test_the_hub_behind_the_box(box, box_server):
    with pytest.raises(ww.SlotEmpty):
        box.hub.lamp
    box_server.tell("serve hub")
    wait_for(box, "media_hub_api")
    lamp = box.hub.lamp
    assert lamp.toggle() is True
    assert lamp.on.read() is True
    lamp.brightness.write(ww.Quantity("42 %"))
    assert lamp.brightness.read() == ww.Quantity("42 %")
    with lamp.observe() as seen:
        assert seen.recv(timeout=20)["values"]["on"] is True
        lamp.toggle()
        assert seen.recv(timeout=20)["values"] == {"on": False}


def test_another_api_behind_the_box(box, box_server):
    box_server.tell("serve hub")
    wait_for(box, "media_hub_api")
    toggle = box.hub.lamp.toggle
    assert toggle() is True
    box_server.tell("stop")
    wait_for(box, "Absent")
    with pytest.raises(ww.SlotEmpty):
        toggle()
    # the ids of the hub's API name other items in the box's
    box_server.tell("serve box")
    wait_for(box, "media_box_api")
    assert box.hub.volume.read() == ww.Quantity("30 %")
    with pytest.raises(ww.SlotChanged):
        toggle()
