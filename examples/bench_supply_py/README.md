# bench_supply_py

`wire_weaver_py`'s extension module as built from this checkout, for the bench supply example's pytest bench
(EX-19, `tests/test_bench_supply.py`).

`hold.py` holds a channel from Python, and `tests/test_hold.py` kills it (SRV-118).

Not the shipped wheel: that one (vhrdtech/ww_tools) adds a Python package and logring's submodule around the same
`init`.
