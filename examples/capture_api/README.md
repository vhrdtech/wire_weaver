# capture_api

API of the logic analyzer example: eight digital inputs that record a burst of samples, which must arrive complete and
in order.

| Item        | Kind                     | What it shows                                                    |
|-------------|--------------------------|------------------------------------------------------------------|
| `samples`   | reliable stream function | blocks kept on the device until the host acknowledges them       |
| `edges`     | counted stream           | positions and the exact number of items the host missed          |
| `record`    | method                   | records a burst                                                  |
| `vio`       | `ro+observe+batched`     | every measurement, observed in batches                           |
| `threshold` | `rw+observe`             | a bounded setting that observers follow                          |

The simulated analyzer and its host side are in `examples/capture`.
