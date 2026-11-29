# Examples

Each example is a pair: `<name>_api` (the trait and types, `no_std`) and `<name>` (the host side using it). The
docs page [Examples and templates](../docs/examples/examples.md) lists them with what each one shows. Roughly by
increasing complexity:

* `minimal_shrink_wrap` - using the ShrinkWrap wire format directly
* `compare_wire_formats` - wire size of ShrinkWrap compared with other formats
* `blinky_api`, `blinky` - the smallest API with two methods, and its client; start here
* `thermometer_api`, `thermometer_device`, `thermometer` - a sensor device written once: simulated on the PC over
  WebSocket, and firmware for the Nucleo G0B1RE and the Pico 2 (`examples_mcu`)
* `capture_api`, `capture` - a logic analyzer: a reliable recording, counted edges and batched observing, simulated on the PC over WebSocket
* `console_api`, `console` - a shell's text output as a compressed counted stream, read compressed and raw
* `shared_bench_api`, `shared_bench`, `shared_bench_py` - a test fixture shared through the ww hub: a bit rate sweep
  claims one bus, a viewer and a Python monitor run beside it
* `blinky_api_evolved`, `blinky_evolved` - the same API evolved with a new method, used with old firmware
* `blinky_py` - Python wheel wrapping the `blinky` client
* `all_gpio_api`, `all_gpio` - arrays of traits from the standard library (`ww_gpio`)
* `uart_api`, `uart` - USB/Ethernet/CAN to UART bridge
* `defmt_log_api`, `defmt_log` - the firmware's `defmt` log streamed to the host with `ww_log`
* `settings_api`, `settings` - two properties kept across a reboot by `ww_settings`, on a simulated flash
* `dissector_api`, `dissector` - arrays whose elements a host finds by a key instead of an index
* `media_hub_api`, `media_box_api`, `media_box` - a TV box with mount slots: a home hub, another process, serves the
  `hub` slot and apps the `apps` slots
* `motor_demo_api`, `motor_demo` - a field oriented motor controller on a simulated motor, its ~50 variables observed
  in three rate tiers (`docs/examples/motor_demo.md`)
