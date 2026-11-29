# capture_py

Python scripts of the logic analyzer example (`record.py`, `resume.py`, `edges.py`, `observe_vio.py`, `offline.py`), run against the simulated device (`capture_sim`):

```sh
cargo run -p capture --example capture_sim   # terminal 1
uv run python record.py                      # terminal 2, in this directory
```

The crate builds `wire_weaver_py` of this checkout as the `wire_weaver` module; outside this repository, install the `wire_weaver` wheel from vhrdtech/ww_tools instead. `just test-capture-py` runs the scripts against a simulated device and checks their output against `docs/generated/capture/`.
