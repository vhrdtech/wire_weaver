"""A module over a generated client with wire_weaver_py's classes in it (TOOL-48)."""

import pytest
import scope_native
from scope_native import Quantity, Scope


def test_classes_are_registered():
    for name in ("Device", "Quantity", "Stream", "Sink", "Observer", "Disconnected", "RemoteError"):
        assert hasattr(scope_native, name)
    assert not hasattr(scope_native, "connect")


def test_one_quantity(server):
    scope = Scope(server.socket)
    scope.level = Quantity("250 mV")
    tree = scope.tree()
    assert isinstance(tree, scope_native.Device)
    assert type(tree.level.read()) is type(scope.level) is Quantity
    assert tree.level.read() == scope.level == Quantity("0.25 V")
    with pytest.raises(ValueError):
        scope.level = Quantity("1 A")


def test_one_connection(server):
    scope = Scope(server.socket)
    tree = scope.tree()
    with tree.shots as shots:
        assert [shots.recv(timeout=20) for _ in range(3)] == [0, 1, 2]
    # the tree goes, the client stays
    del tree, shots
    assert scope.level == Quantity("0 V")
    with pytest.raises(scope_native.RemoteError):
        scope.tree().arm(Quantity("6 V"))


def test_errors_of_the_client(server):
    scope = Scope(server.socket)
    tree = scope.tree()
    server.kill()
    with pytest.raises(scope_native.Disconnected):
        scope.level
    with pytest.raises(scope_native.Disconnected):
        tree.level.read()
