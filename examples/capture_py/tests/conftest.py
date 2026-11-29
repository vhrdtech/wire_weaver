"""The simulated logic analyzer for the scripts' tests, and the check of what a script prints against the book's copy
in docs/generated/capture/.
"""

import sys
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parents[1] / "tests" / "book_outputs"))

import book_sim  # noqa: E402


@pytest.fixture(scope="session")
def sim_exe():
    """The simulated logic analyzer's executable, built once per test session."""
    return book_sim.build_sim("capture", "capture_sim")


@pytest.fixture
def sim_url(sim_exe):
    """A simulated logic analyzer on a free port, stopped after the test: each test starts from a fresh device."""
    yield from book_sim.serve(sim_exe, "logic analyzer at ")


def check_output(script, main, url, output):
    """Runs `main(url)` and checks what it prints against `output` in docs/generated/capture/."""
    book_sim.check_output("capture", script, main, url, output)
