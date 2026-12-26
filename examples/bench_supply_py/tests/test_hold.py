"""A hold on a channel (SRV-118), from Python: the simulated bench supply switches the output off when the script that
holds it is killed. The tests wait for the output, never for a time; the deadline only ends a test that hangs.
"""

import subprocess
import sys
import time
from contextlib import contextmanager
from pathlib import Path

import pytest
import wire_weaver as ww

import hold

SCRIPT = Path(hold.__file__)
HANGS_AFTER_S = 60


@contextmanager
def running_script(url):
    """hold.py in a process of its own, with its output on."""
    script = subprocess.Popen(
        [sys.executable, str(SCRIPT), url], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
    )
    try:
        assert script.stdout.readline().startswith("output on")
        yield script
    finally:
        script.kill()
        script.wait()


def wait_until_off(channel):
    deadline = time.monotonic() + HANGS_AFTER_S
    while channel.output_on.read():
        assert time.monotonic() < deadline, "the output stays on"
        time.sleep(0.01)


def test_a_killed_script_switches_the_output_off(sim_url):
    with running_script(sim_url) as script:
        script.kill()
        script.wait()
    with ww.connect(websocket_url=sim_url) as dev:
        wait_until_off(dev.channel[0])
        # it was the script that had set them: only the output went to its safe value
        assert dev.channel[0].voltage_limit.read().value == 5_000


def test_a_script_that_ends_switches_the_output_off(sim_url):
    with running_script(sim_url) as script:
        script.communicate("\n")
        assert script.returncode == 0
    with ww.connect(websocket_url=sim_url) as dev:
        wait_until_off(dev.channel[0])


def test_a_lost_hold_is_an_error_at_the_next_call(sim_url):
    with ww.connect(websocket_url=sim_url) as dev:
        channel = dev.channel[0]
        hold.set_limits(channel)
        with pytest.raises(ww.HoldLost):
            with channel.hold("hangs", auto_feed=False):
                channel.set_output(True)
                wait_until_off(channel)
                channel.set_output(True)
        assert not channel.output_on.read()


def test_the_loop_feeds_its_own_hold(sim_url, capsys):
    with ww.connect(websocket_url=sim_url) as dev:
        hold.set_limits(dev.channel[0])
        hold.soak(dev.channel[0], 1)
        wait_until_off(dev.channel[0])
    assert len(capsys.readouterr().out.splitlines()) == 1
