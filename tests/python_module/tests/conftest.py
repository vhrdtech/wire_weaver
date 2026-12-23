"""The connection of the module's tests to the program on the other side."""

import pytest
import wire_weaver as ww

from server import server, server_exe  # noqa: F401 (fixtures)


@pytest.fixture
def connect(server):
    """Connects to the server: `connect(timeout=1.0)`."""
    return lambda **kwargs: ww.connect(local_socket=server.socket, **kwargs)


@pytest.fixture
def scope(connect):
    with connect(timeout=20.0) as dev:
        yield dev
