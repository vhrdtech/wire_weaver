"""The program on the other side, a process of its own per test: `local_socket_server` of tests/local_socket, or the
device with holds, `hold_pytest_device`."""

import json
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[3]


def build(package, binary):
    """The path of `binary`, built from this checkout."""
    built = subprocess.run(
        ["cargo", "build", "-q", "-p", package, "--bin", binary, "--message-format=json"],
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


class Server:
    """A running server."""

    def __init__(self, exe, socket):
        self.socket = socket
        self.process = subprocess.Popen([exe, socket], stdout=subprocess.PIPE)
        assert self.process.stdout.readline() == b"listening\n"

    def kill(self):
        """SIGKILL: the server says nothing before it is gone."""
        self.process.kill()
        self.process.wait()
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
