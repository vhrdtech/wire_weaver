"""The scripts against the simulated logic analyzer: what each prints is what the book shows."""

from conftest import check_output

import edges
import observe_vio
import offline
import record
import resume


def test_record_prints_what_the_book_shows(sim_url):
    check_output("record.py", record.main, sim_url, "record_py.txt")


def test_resume_prints_what_the_book_shows(sim_url):
    check_output("resume.py", resume.main, sim_url, "resume_py.txt")


def test_edges_prints_what_the_book_shows(sim_url):
    check_output("edges.py", edges.main, sim_url, "edges_py.txt")


def test_observe_vio_prints_what_the_book_shows(sim_url):
    check_output("observe_vio.py", observe_vio.main, sim_url, "observe_vio_py.txt")


def test_offline_prints_what_the_book_shows(sim_url):
    check_output("offline.py", offline.main, sim_url, "offline_py.txt")
