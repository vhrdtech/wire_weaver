"""`connect(local_socket=PATH)` against a server in another process (TOOL-27)."""

import socket
import threading

import numpy
import pytest
import wire_weaver as ww

Q = ww.Quantity


def shots(n):
    return list(range(n))


def test_methods_and_properties(scope):
    assert scope.amplify(Q("1500 mV")) == Q("3 V")
    assert scope.amplify(Q("1500 mV"), gain=3) == Q("4500 mV")
    scope.timebase.write(Q("20 us"))
    assert scope.timebase.read() == Q("20 us")
    scope.input[1].write(Q("7 mV"))
    assert scope.input[1].read() == Q("7 mV")
    assert scope.channel[1].number() == 1


def test_error_result(scope):
    with pytest.raises(ww.RemoteError) as e:
        scope.arm(Q("6 V"))
    assert e.value.value == {"OverRange": {"max": Q("5 V")}}
    assert scope.arm(Q("5 V")) == 1
    with pytest.raises(ww.RemoteError) as e:
        scope.channel[0].scale.write(Q("6 V"))
    assert e.value.value == {"OverRange": {"max": Q("5 V")}}


def test_streams(scope):
    with scope.shots as stream:
        assert [stream.recv(timeout=20) for _ in shots(3)] == shots(3)
        with pytest.raises(TimeoutError):
            stream.recv(timeout=0.05)
    # the server ends this one
    burst = scope.burst
    assert burst.open(4) == 4
    with pytest.raises(ww.WireWeaverError, match="open already"):
        burst.open(4)
    assert [burst.recv(timeout=20) for _ in shots(4)] == shots(4)
    with pytest.raises(ww.RemoteError) as e:
        scope.burst.open(count=0)
    assert e.value.value == "Nothing"
    for stream in (scope.history, scope.samples):
        with stream:
            assert len([stream.recv(timeout=20) for _ in shots(3)]) == 3


def test_sinks(scope):
    with scope.waveform as sink:
        sink.send(bytes(100))
    with scope.notes as sink:
        sink.send({"text": "hello", "shot": 3})
    log = []
    while len(log) < 2:
        log = scope.log.read()
    assert {"text": "hello", "shot": 3} in log
    assert {"text": "100 bytes", "shot": None} in log


def test_observe(scope):
    with scope.api.observe({"level": None}) as levels:
        assert levels.recv(timeout=20)["values"] == {"level": Q("0 V")}
        scope.level.write(Q("250 mV"))
        assert levels.recv(timeout=20)["values"] == {"level": Q("250 mV")}


def test_columns_are_plain_numbers(scope):
    """What numpy gets of an item with a unit: the stored numbers, in millivolts here."""
    with scope.samples as stream:
        batch = stream.recv_batch(timeout=20)
    column = batch["level.value"]
    assert column.dtype == numpy.int32 and column.tolist() == shots(3)
    assert (column * Q("1 mV"))[2] == Q("2 mV")


def in_thread(f):
    """`f` in a thread of its own; its exception, or None, is in the list once it ended."""
    raised = []

    def run():
        try:
            f()
            raised.append(None)
        except BaseException as e:
            raised.append(e)

    thread = threading.Thread(target=run)
    thread.start()
    return thread, raised


def wait_until_hanging(scope):
    # each read is a call made while the other thread waits: it doesn't hold the GIL or the connection
    while scope.hanging.read().value == 0:
        pass


def test_peer_dies_in_a_call(server, scope):
    stream = scope.shots
    stream.open()
    assert [stream.recv(timeout=20) for _ in shots(3)] == shots(3)
    thread, raised = in_thread(scope.hang)
    wait_until_hanging(scope)
    server.kill()
    thread.join(20)
    assert isinstance(raised[0], ww.Disconnected)
    # iterators end, calls raise at once
    assert list(stream) == []
    with pytest.raises(ww.Disconnected):
        stream.recv()
    with pytest.raises(ww.Disconnected):
        scope.log.read()
    scope.disconnect()


def test_peer_dies_while_iterating(server, scope):
    with scope.shots as stream:
        for shot in stream:
            if shot == 2:
                server.kill()
    assert shot == 2


def test_call_never_answered(connect):
    with connect(timeout=0.2) as dev:
        with pytest.raises(TimeoutError):
            dev.hang()
        # the connection stays
        assert dev.arm(Q("1 V")) == 1


def test_closed_by_us(scope):
    scope.disconnect()
    with pytest.raises(ww.Disconnected):
        scope.log.read()


def test_two_programs_at_once(connect, scope):
    with connect() as other:
        other.level.write(Q("1 V"))
        assert scope.level.read() == Q("1 V")


def test_nothing_listens(tmp_path):
    with pytest.raises(ww.WireWeaverError):
        ww.connect(local_socket=tmp_path / "nobody.sock")


def test_peer_never_speaks(tmp_path):
    path = tmp_path / "silent.sock"
    with socket.socket(socket.AF_UNIX) as silent:
        silent.bind(str(path))
        silent.listen()
        with pytest.raises((ww.WireWeaverError, TimeoutError)):
            ww.connect(local_socket=path, timeout=0.2)


def test_points_follow_exact_units(scope):
    """A temperature minus a temperature is a difference, a sum of two has no meaning."""
    room = scope.ambient.read()
    assert str(room) == "20 °C"
    scope.ambient.write(room - Q("25 K"))
    frost = scope.ambient.read()
    assert str(frost) == "-5 °C"
    assert room - frost == Q("25 K")
    assert frost + (room - frost) == room
    assert room > frost
    with pytest.raises(ValueError):
        room + frost
    with pytest.raises(ValueError):
        room * 2
