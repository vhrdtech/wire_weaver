"""`with node.hold(who)` against a device in another process (SRV-118). Its hold times are an hour, so that no test
depends on how fast the PC is; a test that loses a hold asks for a short time and waits until it is lost."""

import threading

import pytest
import wire_weaver as ww


def last(level):
    return level.hold("").describe()["last"]


def lose(hold):
    """Waits until `hold`, which nobody feeds, is lost."""
    with pytest.raises(ww.HoldLost) as e:
        while True:
            hold.check()
    return e.value


def test_a_normal_exit_closes(bench):
    with bench.motor.hold("bench") as hold:
        assert hold.time == 3600.0
        hold.feed()
        hold.check()
        bench.motor.enabled.write(True)
        assert bench.motor.hold("").describe()["holder"] == "bench"
    assert (last(bench.motor)["event"], last(bench.motor)["who"]) == ("Closed", "bench")
    assert bench.motor.hold("").describe()["holder"] is None


def test_an_exception_is_a_loss(bench):
    with pytest.raises(ZeroDivisionError):
        with bench.motor.hold("bench"):
            1 / 0
    assert last(bench.motor)["event"] == "Lost"


def test_a_lost_hold_raises_at_the_next_call(bench):
    hold = bench.motor.hold("bench", time=0.05, auto_feed=False)
    hold.take()
    assert hold.time == 0.05
    lose(hold)
    with pytest.raises(ww.HoldLost, match="the hold on motor was lost") as e:
        bench.motor.enabled.write(True)
    assert isinstance(e.value, ww.WireWeaverError)
    assert e.value.level == "motor"
    assert e.value.ago >= 0
    with pytest.raises(ww.HoldLost):
        hold.feed()
    with pytest.raises(ww.HoldLost):
        hold.close()
    # taking it again opens the level
    with bench.motor.hold("bench"):
        bench.motor.enabled.write(True)


def test_the_end_of_the_block_tells_of_a_loss(bench):
    with pytest.raises(ww.HoldLost):
        with bench.motor.hold("bench", time=0.05, auto_feed=False) as hold:
            lose(hold)


def test_leave(bench):
    with bench.output.hold("bench") as hold:
        hold.leave()
    assert last(bench.output)["event"] == "Left"
    with bench.motor.hold("bench") as hold:
        with pytest.raises(ww.RemoteError):
            hold.leave()
    assert last(bench.motor)["event"] == "Lost"


@pytest.mark.parametrize("raises", [False, True])
def test_the_end_stops_the_signs_while_another_thread_uses_the_hold(bench, raises):
    inside, leave = threading.Event(), threading.Event()

    class Slow:
        """A value of the wrong type: the call that converts it is under way until it may name it in its error."""

        def __repr__(self):
            inside.set()
            leave.wait()
            return "Slow"

    def use(hold):
        with pytest.raises(TypeError, match="Slow"):
            hold.values([(bench.motor.enabled, Slow())])

    hold = bench.motor.hold("bench", time=0.2)
    expected = ZeroDivisionError if raises else ww.WireWeaverError
    with pytest.raises(expected):
        with hold:
            other = threading.Thread(target=use, args=(hold,))
            other.start()
            inside.wait()
            if raises:
                1 / 0
    # the other thread is still in its call, and nothing feeds the hold
    while bench.motor.hold("").describe()["holder"] is not None:
        pass
    assert last(bench.motor)["event"] == "Lost"
    with pytest.raises(ww.WireWeaverError, match="not taken"):
        hold.feed()
    leave.set()
    other.join()


def test_misuse_is_refused(bench):
    hold = bench.motor.hold("bench")
    with pytest.raises(ww.WireWeaverError, match="not taken"):
        hold.feed()
    hold.close()
    for time in (0, -1, float("nan")):
        with pytest.raises(ValueError, match="hold time"):
            bench.motor.hold("bench", time=time)
    with hold:
        assert "token" not in repr(hold).lower()
        with pytest.raises(ww.WireWeaverError, match="already"):
            hold.take()
        with pytest.raises(ww.WireWeaverError, match="already"):
            bench.motor.hold("bench").take()
        with pytest.raises(ww.WireWeaverError, match="under the held level"):
            hold.values([(bench.output.on, False)])
