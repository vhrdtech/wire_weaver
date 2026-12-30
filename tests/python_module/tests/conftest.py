"""The connection of the module's tests to the program on the other side."""

import pytest
import wire_weaver as ww

from server import (  # noqa: F401 (fixtures)
    arming_exe,
    arming_server,
    bench_exe,
    bench_server,
    box_exe,
    box_server,
    server,
    server_exe,
    tv_exe,
    tv_server,
)


@pytest.fixture
def connect(server):
    """Connects to the server: `connect(timeout=1.0)`."""
    return lambda **kwargs: ww.connect(local_socket=server.socket, **kwargs)


@pytest.fixture
def scope(connect):
    with connect(timeout=20.0) as dev:
        yield dev


@pytest.fixture
def bench(bench_server):
    with ww.connect(local_socket=bench_server.socket, timeout=20.0) as dev:
        yield dev


@pytest.fixture
def rig(arming_server):
    """The bench whose levels are armed."""
    with ww.connect(local_socket=arming_server.socket, timeout=20.0) as dev:
        yield dev


@pytest.fixture
def tv(tv_server):
    """The TV with a `hub` slot, empty until `tv_server.tell("load ..")`."""
    with ww.connect(local_socket=tv_server.socket, timeout=20.0) as dev:
        yield dev


@pytest.fixture
def box(box_server):
    """The box whose `hub` slot forwards to another server, none until `box_server.tell("serve ..")`."""
    with ww.connect(local_socket=box_server.socket, timeout=20.0) as dev:
        yield dev
