"""`with node.arm(who)` against a device in another process (SRV-122). Its times are an hour, so that no test depends on
how fast the PC is; a test that loses a level asks for a short time and waits until it is lost."""

import gc
import os
import signal
import subprocess
import sys
import threading

import pytest
import wire_weaver as ww


def state(level):
    return level.arming.state.read()


def ended(level):
    """How the last arming of `level` ended, and the program that had it."""
    last = state(level)["Ended"]
    return last["end"]["why"], last["by"]


def lose(armed):
    """Waits until `armed`, which nobody pings, is lost."""
    with pytest.raises(ww.ArmingLost) as e:
        while True:
            armed.check()
    return e.value


def test_a_normal_exit_closes(rig):
    with rig.motor.arm("bench") as armed:
        assert armed.time == 3600.0
        assert not armed.keeps_going
        armed.ping()
        armed.check()
        rig.motor.enabled.write(True)
        assert state(rig.motor)["Armed"]["by"] == "bench"
    assert ended(rig.motor) == ("Closed", "bench")


def test_an_exception_is_a_loss(rig):
    with pytest.raises(ZeroDivisionError):
        with rig.motor.arm("bench"):
            1 / 0
    assert ended(rig.motor) == ("Lost", "bench")


def test_a_lost_level_raises_at_the_next_call(rig):
    armed = rig.motor.arm("bench", time=0.05, auto_ping=False)
    assert armed.time == 0.05
    lose(armed)
    with pytest.raises(ww.ArmingLost, match="the arming of motor was lost") as e:
        rig.motor.enabled.write(True)
    assert isinstance(e.value, ww.WireWeaverError)
    assert e.value.level == "motor"
    assert e.value.ago >= 0
    # what the program knows: nobody answered in time, or the device said so
    assert e.value.why in ("silent", "time_over")
    assert e.value.failed in (None, 0)
    with pytest.raises(ww.ArmingLost):
        armed.ping()
    with pytest.raises(ww.ArmingLost):
        armed.disarm()
    # arming it again opens the level
    with rig.motor.arm("bench"):
        rig.motor.enabled.write(True)


def test_the_end_of_the_block_tells_of_a_loss(rig):
    with pytest.raises(ww.ArmingLost):
        with rig.motor.arm("bench", time=0.05, auto_ping=False) as armed:
            lose(armed)


def test_leave(rig):
    with rig.output.arm("bench") as armed:
        armed.disarm("leave")
    assert ended(rig.output) == ("Left", "bench")
    assert state(rig.output)["Ended"]["end"]["kept"]
    with rig.motor.arm("bench") as armed:
        with pytest.raises(ww.RemoteError):
            armed.disarm(how="leave")
    assert ended(rig.motor) == ("Lost", "bench")


@pytest.mark.skipif(not hasattr(signal, "SIGSTOP"), reason="holds the device with SIGSTOP")
@pytest.mark.parametrize("raises", [False, True])
def test_the_end_stops_the_pings_while_another_thread_uses_the_arming(rig, arming_server, raises):
    armed = rig.motor.arm("bench")
    pinging = threading.Event()

    def use():
        pinging.set()
        armed.ping()

    other = threading.Thread(target=use, daemon=True)
    pid = arming_server.process.pid
    interval = sys.getswitchinterval()
    expected = ZeroDivisionError if raises else ww.WireWeaverError
    try:
        # A stopped device answers no ping, so the other thread stays in its call. With no forced switch between
        # threads, this one goes on only once the other gave up the interpreter, which it does inside `ping()`.
        os.kill(pid, signal.SIGSTOP)
        os.waitpid(pid, os.WUNTRACED)
        sys.setswitchinterval(1000)
        with pytest.raises(expected):
            with armed:
                other.start()
                pinging.wait()
                if raises:
                    1 / 0
        with pytest.raises(ww.WireWeaverError, match="disarmed"):
            armed.ping()
    finally:
        sys.setswitchinterval(interval)
        os.kill(pid, signal.SIGCONT)
    other.join()
    # the other thread let go of it last, which told the device that the program is lost
    assert ended(rig.motor) == ("Lost", "bench")


def test_misuse_is_refused(rig):
    for time in (0, -1, float("nan")):
        with pytest.raises(ValueError, match="arming time"):
            rig.motor.arm("bench", time=time)
    with rig.motor.arm("bench") as armed:
        assert repr(armed) == "<arming of 'motor' for \"bench\", armed>"
        with pytest.raises(ww.WireWeaverError, match="armed motor already"):
            rig.motor.arm("bench")
        with pytest.raises(ValueError, match="no end of an arming"):
            armed.disarm("stopped")
        armed.disarm()
        # once is enough
        armed.disarm()
        with pytest.raises(ww.WireWeaverError, match="disarmed"):
            armed.ping()
    with pytest.raises(ww.WireWeaverError, match="disarmed"):
        with armed:
            pass
    assert ended(rig.motor) == ("Closed", "bench")


def test_the_arming_keeps_its_connection(arming_server):
    def start():
        return ww.connect(local_socket=arming_server.socket, timeout=20.0).motor.arm("bench")

    armed = start()
    gc.collect()
    armed.ping()
    armed.disarm()


def test_a_trait_the_bundle_only_names_is_armed(arming_server, tmp_path):
    """With no snapshot of `ww_arming` to be had, the client knows the trait by its name only."""
    script = """
import sys, wire_weaver as ww
dev = ww.connect(local_socket=sys.argv[1], timeout=20.0)
try:
    dir(dev.motor.arming)
except AttributeError as e:
    assert "is not inlined" in str(e), e
else:
    raise SystemExit("the trait was found after all: this test proves nothing")
with dev.motor.arm("bench") as armed:
    armed.ping()
"""
    nothing = {name: str(tmp_path) for name in ("HOME", "CARGO_HOME", "WIRE_WEAVER_HOME")}
    env = os.environ | nothing | {"WW_OFFLINE": "1"}
    subprocess.run([sys.executable, "-c", script, str(arming_server.socket)], cwd=tmp_path, env=env, check=True)


def test_a_second_block_on_an_arming_is_refused(rig):
    with rig.motor.arm("bench") as armed:
        with pytest.raises(ww.WireWeaverError, match="block already"):
            with armed:
                pass
        armed.ping()
    assert ended(rig.motor) == ("Closed", "bench")


def test_a_level_that_is_armed_takes_no_hold(rig):
    with pytest.raises(ww.WireWeaverError, match=r"use arm\(who\)"):
        rig.motor.hold("bench")


def test_a_level_that_only_has_holds_is_not_armed(bench):
    with pytest.raises(ww.WireWeaverError, match=r"use hold\(who\)"):
        bench.motor.arm("bench")


def test_a_property_the_device_does_not_observe(rig):
    """The device's API describes `state` as observable, its firmware leaves that out of one level (SRV-132)."""
    with rig.motor.arming.observe({"state": None}) as seen:
        assert "state" in seen.recv(timeout=20)["values"]
    with pytest.raises(ww.WireWeaverError, match="doesn't observe state .*read instead"):
        rig.output.arming.observe({"state": None})
    assert state(rig.output) == state(rig.motor)
