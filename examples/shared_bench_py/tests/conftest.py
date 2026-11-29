"""The shared bench for the monitor's test, and the check of what it prints against the book's copy in
docs/generated/shared_bench/. A stale file fails; WW_BOOK_OUTPUTS=write (`just book-outputs`) writes it again.

`shared_bench_hub_device` (`examples/shared_bench/src/bin/hub_device.rs`) hosts the ww hub, the simulated fixture
on a local socket and a sweep holding bus 0 in one process; the `bench_key` fixture starts it with a private
`WW_RUNTIME_DIR` and yields the fixture's device key.
"""

import contextlib
import io
import os
import subprocess
import sys
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parents[1]
ROOT = HERE.parents[1]
GENERATED = ROOT / "docs" / "generated" / "shared_bench"

sys.path.insert(0, str(HERE))


@pytest.fixture(scope="module")
def bench_key(tmp_path_factory):
    """The hub, the fixture and the sweep, in a runtime dir of their own; the fixture's key once the sweep holds bus 0."""
    runtime_dir = tmp_path_factory.mktemp("ww-runtime")
    env = dict(os.environ, WW_RUNTIME_DIR=str(runtime_dir))
    process = subprocess.Popen(
        ["cargo", "run", "-q", "-p", "shared_bench", "--bin", "shared_bench_hub_device"],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        text=True,
    )
    line = process.stdout.readline()
    if line.strip() != "ready":
        process.kill()
        raise RuntimeError(f"shared_bench_hub_device: {line!r}, exit {process.poll()}")
    os.environ["WW_RUNTIME_DIR"] = str(runtime_dir)
    try:
        yield f"ipc:{runtime_dir / 'ww' / 'shared-bench.sock'}"
    finally:
        del os.environ["WW_RUNTIME_DIR"]
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()


def check_output(script, main, key, output):
    """Runs `main(key)` and checks what it prints, after a `$ python <script> KEY` line, against `output`."""
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        main(key)
    text = f"$ python {script} KEY\n" + out.getvalue()
    path = GENERATED / output
    if os.environ.get("WW_BOOK_OUTPUTS") == "write":
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    assert path.read_text() == text, f"{path} is stale: run `just book-outputs`"
