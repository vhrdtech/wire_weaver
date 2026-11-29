| Case | Level | Updates/s | Values/s | Bytes/s | Bytes per update | As StreamData | Saving |
|---|---|---|---|---|---|---|---|
| all 52: `foc` and `control` every 1 ms, `telemetry` every 20 ms | `foc` | 1000 | 21000 | 149.0 kB/s | 149 | 202.0 kB/s | 26 % |
| all 52: `foc` and `control` every 1 ms, `telemetry` every 20 ms | `control` | 1000 | 18000 | 115.0 kB/s | 115 | 164.0 kB/s | 30 % |
| all 52: `foc` and `control` every 1 ms, `telemetry` every 20 ms | `telemetry` | 50 | 650 | 3.6 kB/s | 73 | 5.8 kB/s | 38 % |
| `foc` every PWM period, `time_scale` 0.01 | `foc` | 250 | 5250 | 37.2 kB/s | 149 | 50.5 kB/s | 26 % |
