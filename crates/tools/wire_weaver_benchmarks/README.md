# wire_weaver_benchmarks

Benchmarks of `wire_weaver`. `authorize_bench` times a call of the door lock's `unlock` in the same process: on the
implementation itself, through `Authorized` with a hook that allows it without reading the arguments, with one that
reads their bytes, and with one that renders them as ww_json text. The first two differ only by the hook's check:
arguments a hook doesn't read cost nothing.

```sh
just authorize-bench
```
