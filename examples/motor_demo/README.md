# motor_demo

> The motor controller demo: a field oriented controller on a simulated motor, its variables observed in three rate
> tiers

The device runs a controller and a small motor model on simulated time and serves `motor_demo_api`. The command
observes its properties and shows what that costs on the link:

```sh
cargo run --release -p motor_demo -- observe --compare
cargo run --release -p motor_demo -- device --listen 127.0.0.1:9000
cargo run --release -p motor_demo -- observe --udp 127.0.0.1:9000 --prop i_q=every:1ms,speed_electrical,fault
source <(COMPLETE=bash target/release/motor_demo)
```

The book's page is [Motor controller demo](../../docs/examples/motor_demo.md).
