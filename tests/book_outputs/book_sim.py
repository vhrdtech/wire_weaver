"""Helpers of the example Python projects' tests: a simulated device on a free port, and the check of what a script
prints against the book's copy in docs/generated/. A stale file fails; WW_BOOK_OUTPUTS=write (`just book-outputs`)
writes it again.
"""

import contextlib
import io
import json
import os
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def build_sim(package, example):
    """Builds the simulated device `example` of `package` and returns its executable's path."""
    build = subprocess.run(
        ["cargo", "build", "-q", "-p", package, "--example", example, "--message-format=json"],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        text=True,
        check=True,
    )
    for line in build.stdout.splitlines():
        msg = json.loads(line)
        if msg.get("reason") == "compiler-artifact" and msg["target"]["name"] == example:
            return msg["executable"]
    raise AssertionError(f"cargo built no {example}")


def serve(exe, banner, *flags):
    """Starts the simulated device on a free port; yields its URL from the first line, `banner` and the URL; stops it."""
    sim = subprocess.Popen([exe, "--port", "0", *flags], stdout=subprocess.PIPE, text=True)
    try:
        line = sim.stdout.readline()
        assert line.startswith(banner), line
        yield line.removeprefix(banner).strip()
    finally:
        sim.terminate()
        sim.wait(timeout=10)


def check_output(generated, script, main, url, output):
    """Runs `main(url)` and checks what it prints, after a `$ python <script>` line, against `generated/output`."""
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        main(url)
    text = f"$ python {script}\n" + out.getvalue()
    path = ROOT / "docs" / "generated" / generated / output
    if os.environ.get("WW_BOOK_OUTPUTS") == "write":
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    assert path.read_text() == text, f"{path} is stale: run `just book-outputs`"
