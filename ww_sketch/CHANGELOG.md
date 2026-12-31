# ww_sketch changelog

## Unreleased

### Features

- The example `sketch_rp2` has the chip ID as its USB serial number and a `bootloader` call (SRV-125).
- `RttPort`, with the feature `rtt`: a debug probe is the cable of a sketch (SRV-125).
- `Sketch::plot`: numbers the loop pushes reach clients as a line, with their unit (SRV-125).
- `Sketch::stream` sends numbers from a loop or an interrupt, and clients observe the cells of a sketch (SRV-124).
- `App::blink_error` blinks the number of a setup mistake on an LED (SRV-125).
- `Port::start` gets the API before the first poll, for a USB descriptor (SRV-125).
- `Port::context` and `Polled::context` tell a poll's context, for chips with two cores (SRV-125).
- The feature `live`, on by default, has streams and observing; a firmware without it is smaller (SRV-124).
- `App::run` and `App::delay_ms` run the methods clients called, in the loop (SRV-125).
- `Sketch`, `Port` and `poll`: a registry served beside a blocking loop, on a port of one's own (SRV-125).

### Fixes

- `App::delay_ms` in a `method_in_interrupt` returns `false` at once; it waited forever (SRV-125).
- `App::run` inside a poll runs nothing and returns `false` (SRV-125).
