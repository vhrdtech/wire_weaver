"""The monitor against the shared bench while the sweep holds bus 0: what it prints is what the book shows."""

from conftest import check_output

import monitor


def test_monitor_prints_what_the_book_shows(bench_key):
    check_output("monitor.py", monitor.main, bench_key, "monitor_py.txt")
