# motor_demo_api

> API of the motor controller demo: about 50 variables in three rate tiers, observed while it runs

A VESC-like FOC controller as a `#[ww_api_root]` trait. It has four levels: `foc` (21 values at 25 kHz), `control`
(setpoints and the 1 kHz loop), `telemetry` (totals at 50 Hz) and `sim` (the simulation's settings). The device and
the host side are `motor_demo`; the book's page is [Motor controller demo](../../docs/examples/motor_demo.md).
