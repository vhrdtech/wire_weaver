"""The program on the other side, a process of its own per test: `local_socket_server` of tests/local_socket, or the
device with holds, `hold_pytest_device`, the one whose levels are armed, `examples/arming_pytest_device.rs` here,
the one with mount slots, `mount_pytest_device` of tests/mount_module, or the box that forwards to another program,
`examples/forwarder_pytest_device.rs` here."""

import json
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[3]


def build(package, binary, kind="--bin"):
    """The path of `binary`, built from this checkout."""
    built = subprocess.run(
        ["cargo", "build", "-q", "-p", package, kind, binary, "--message-format=json"],
        cwd=ROOT,
        check=True,
        stdout=subprocess.PIPE,
    )
    messages = [json.loads(line) for line in built.stdout.splitlines()]
    return next(m["executable"] for m in messages if m.get("executable"))


@pytest.fixture(scope="session")
def server_exe():
    return build("local_socket", "local_socket_server")


@pytest.fixture(scope="session")
def bench_exe():
    return build("hold_pytest_device", "hold_pytest_device")


@pytest.fixture(scope="session")
def arming_exe():
    return build("python_module", "arming_pytest_device", "--example")


@pytest.fixture(scope="session")
def tv_exe():
    return build("mount_module", "mount_pytest_device")


@pytest.fixture(scope="session")
def box_exe():
    return build("python_module", "forwarder_pytest_device", "--example")


class Server:
    """A running server."""

    def __init__(self, exe, socket):
        self.socket = socket
        self.process = subprocess.Popen([exe, socket], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        assert self.process.stdout.readline() == b"listening\n"

    def tell(self, command):
        """Has the server do `command`, which its next request finds done."""
        self.process.stdin.write(f"{command}\n".encode())
        self.process.stdin.flush()
        assert self.process.stdout.readline() == b"done\n", command

    def kill(self):
        """SIGKILL: the server says nothing before it is gone."""
        self.process.kill()
        self.process.wait()
        self.process.stdin.close()
        self.process.stdout.close()


@pytest.fixture
def server(server_exe, tmp_path):
    server = Server(server_exe, tmp_path / "scope.sock")
    yield server
    server.kill()


@pytest.fixture
def bench_server(bench_exe, tmp_path):
    server = Server(bench_exe, tmp_path / "bench.sock")
    yield server
    server.kill()


@pytest.fixture
def arming_server(arming_exe, tmp_path):
    server = Server(arming_exe, tmp_path / "arming.sock")
    yield server
    server.kill()


@pytest.fixture
def tv_server(tv_exe, tmp_path):
    server = Server(tv_exe, tmp_path / "tv.sock")
    yield server
    server.kill()


@pytest.fixture
def box_server(box_exe, tmp_path):
    server = Server(box_exe, tmp_path / "box.sock")
    yield server
    server.kill()
