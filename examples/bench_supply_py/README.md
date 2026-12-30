# bench_supply_py

`wire_weaver_py`'s extension module as built from this checkout, for the bench supply example's pytest bench
(EX-19, `tests/test_bench_supply.py`).

`arm.py` arms a channel from Python, and `tests/test_arm.py` kills it (SRV-122). `hold.py` and `tests/test_hold.py` do
the same with a hold (SRV-118), against the simulator started with `--holds`.

Not the shipped wheel: that one (vhrdtech/ww_tools) adds a Python package and logring's submodule around the same
`init`.
