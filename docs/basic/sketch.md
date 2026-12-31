---
level: basic
---

# A prototype in one file

A prototype changes every hour. You try a sensor, add a setting, and want to see a number move on the PC. This page
builds a thermostat on a Raspberry Pi Pico in one file of about 40 lines. There is no separate [[API crate]] and no
generated code, and `ww` and Python still show every item with its name, its range, and its unit.

If you know Arduino, you know the shape: a setup part that runs once, then a loop that runs forever and may wait in it.
The thermostat measures the temperature of the chip and switches a heater when it is too cold. The Pico has no heater,
so its LED stands for one.

## The whole sketch

```rust
--8<-- "examples_mcu/sketch_rp2/src/main.rs:sketch"
```

The first lines name what the firmware and the PC share:

- A `Cell` holds one value. The loop reads it with `get()` and writes it with `set()`, both as plain numbers.
- A `Stream` carries every number that the loop pushes into it. This one keeps up to 32 numbers until they are sent.

The setup part then gives each of them a name that the PC sees:

| Call | What the PC can do |
|---|---|
| `property("setpoint", ..)` | Read and write the value. The device refuses one outside the range of 0 to 60 °C. |
| `.read_only()` | Only read it. |
| `plot("temperature", ..)` | Receive every number, for example to draw a line. |
| `method("reset", ..)` | Call the function that follows the name. |
| `trigger("bootloader", ..)` | Call it to tell the loop, which asks with `take()` and does the work. |

`app.start(cable)` ends the setup. The API is fixed from here on, and the PC can connect.

In the loop, `app.delay_ms(20)` waits for 20 ms, as `delay(20)` does on an Arduino. It also runs the
[[methods]] that the PC called, so use it for every wait.

## Units come from the type

`Cell<Celsius>` is a temperature. The unit is part of the type, so nobody has to guess it from a name such as `temp_c`.
In the loop the value is a plain `f32` in °C, and you calculate with it as usual. On the PC the same value appears as
`30 °C`.

`ww_sketch::units` has the usual ones, such as `Volts`, `Amps`, and `Percent`. A value without a unit is a
`Cell<f32>`, a `Cell<u32>`, or a `Cell<bool>`.

## What runs when

A loop that measures for a long time must not cut the PC off. The sketch therefore answers the PC in an interrupt,
which briefly stops the loop every 2 ms. A read or a write of a [[property]] is done there, whatever the loop does.

A method is different. It waits until the loop calls `app.delay_ms`, and runs there. `reset` therefore never changes
the setpoint in the middle of a calculation, and a method may take its time.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/sketch_poll.svg"
<figcaption>The interrupt answers a read at once. A call of <code>reset</code> waits until the loop is in
<code>delay_ms</code>, and the interrupt sends the reply after it ran.</figcaption>
</figure>

A stop button can't wait for the loop. `app.method_in_interrupt("stop", ..)` runs its function in the interrupt instead.
Such a function sets a cell or a pin and returns. It can't wait: `delay_ms` returns `false` at once there, because the
interrupt has to end before time goes on.

## Flashing the Pico

You need a Pico or a Pico 2 and a USB cable. The LED of the two wireless boards, the Pico W and the Pico 2 W, is not
connected to GPIO 25, so it stays dark there; everything else works.

1. Install the Rust targets, and the linker wrapper that catches a stack overflow:

    ```sh
    rustup target add thumbv6m-none-eabi thumbv8m.main-none-eabihf
    cargo install flip-link
    ```

2. Connect a [[debug probe]] as in [On a Pico 2](pico2.md#wiring), and install [probe-rs](https://probe.rs).
3. Flash the board you have, from `examples_mcu/sketch_rp2`:

    ```sh
    just run pico2     # Raspberry Pi Pico 2, with an RP2350
    just run pico      # Raspberry Pi Pico, with an RP2040
    ```

Without a debug probe, use the boot loader in the chip and
[picotool](https://github.com/raspberrypi/picotool). Hold the BOOTSEL button while you plug in the cable. In
`.cargo/config.toml` of the example, replace the `runner` line of your board with the commented one below it. The same
`just run` command then flashes over USB.

The button is needed only for the first image. After that, `ww call bootloader` restarts the board into the boot loader,
and `just run` flashes the next one.

## Using it from the PC

The PC finds a USB device called `thermostat`. Its serial number is the ID of the chip, so two boards can be told
apart. On a Pico 2 it is the same serial number that the boot loader shows. The RP2040 has no ID of its own, so a Pico
uses the ID of its flash chip. On Linux it needs a permission first, which
[On a Pico 2](pico2.md#flashing) explains. Then `ww` shows and uses the API:

```sh
ww introspect                                       # every item, with its unit and range
ww call setpoint                                    # read a property
ww call 'setpoint = "25 °C"'                        # write it
ww call reset                                       # call the method
ww stream temperature                               # print each number until Ctrl+C
```

A write names the unit, because `25` alone could also mean kelvin. A value outside the range of 0 to 60 °C is refused.
[Temperatures and timestamps](temperatures.md) explains how such readings differ from other numbers. Python connects
to the board in the same way as in [From Python](python.md).

Hold a finger on the chip, and the numbers rise. The sensor can be several degrees off, so set the setpoint near the
values you see, and the LED switches.

## When something is wrong

A mistake in the setup needs no error handling. If two items are both named `heater`, the device serves a single
property, `setup_error`, which says ``two items are named `heater` ``. `ww call setup_error` reads it.

The LED shows the same mistake without a PC. `app.blink_error` blinks its number, pauses, and starts again. When there is
no mistake, it returns at once and the loop runs. These are the numbers a sketch meets most often:

| Blinks | Meaning |
|---|---|
| 1 | More items than fit: 24. |
| 2 | Two items have the same name. |
| 3 | A name has other characters than `a` to `z`, `0` to `9`, and `_`, or doesn't start with a letter. |
| 4 | A range is empty or wider than its type. |
| 7 | The names and the descriptions are too long together. |

### The PC doesn't find the board

First look at the LED: when it blinks a number from the table above, the USB still works, and `ww` can read
`setup_error`. When `ww list` shows no board at all, the cable or the computer may be the cause. Some USB cables carry
only power.

Two errata of the RP2040, the chip of the first Pico, look the same. The
[RP2040 datasheet](https://datasheets.raspberrypi.com/rp2040/rp2040-datasheet.pdf) lists them in appendix B, and the
RP2350 of the Pico 2 has neither:

- **RP2040-E5**, "USB device fails to exit RESET state on busy USB bus", on the chip versions B0 and B1. It happens
  beside a busy device on the same USB hub, such as a USB serial port. The datasheet says: "Connecting the RP2040 to a
  separate USB hub to any busy devices will also fix the problem."
- **RP2040-E15**, "USB Device controller will hang if certain bus errors occur during an IN transfer", on every version.
  It is known from the ports of a Raspberry Pi 4 or 400. The datasheet's remedy is newer firmware for the USB
  controller of that computer: run `sudo rpi-eeprom-update -a` on it.

## A debug probe instead of USB

A board without USB can use the debug probe as its cable, over [RTT](rtt.md). The sketch stays the same, and only the
choice of the cable changes:

```sh
just run pico2 rtt
```

The probe serves one program at a time. Press Ctrl+C once the firmware runs, and then use `ww` with the name of the
chip:

```sh
ww --rtt RP235x stream temperature
```

No interrupt works beside the loop here. `app.delay_ms` alone answers the PC, so a loop that measures for a second
answers after a second.

## Another board

For another board with an RP2040 or an RP2350, change these:

- **The LED.** `board.rs` sets `PIN_25` as the LED, and `Level::Low` as the level at the start. For an LED on another
  pin, name that pin. For an LED that lights when the pin is low, start with `Level::High` and invert the level in
  `set_led`.
- **The flash size.** `LENGTH` of `FLASH` in `pico2.x` (or `pico.x`) is 2048K. Set it to the size of your flash when it
  is smaller, or when the image needs more.
- **An RP2350B**, the RP2350 with more pins: in `Cargo.toml`, replace `embassy-rp/rp235xa` by `embassy-rp/rp235xb`.
  Its temperature sensor is on ADC channel 8 instead of 4, and only this feature makes `embassy-rp` read that one.

`board.rs` in the example holds what belongs to the board: the LED, the temperature sensor, the serial number, the way
back to the boot loader, and the choice of the cable. For another chip, write a `board.rs` of your own. RTT needs only a clock from it:
`RttPort::init(now)`, where `now` gives the time since the start. For another medium, implement the trait
`ww_sketch::Port` as [`examples_mcu/sketch_rp2/src/usb.rs`] does for the USB of the Pico.

## Where to go next

- [An API built at start](../advanced/run_time_registry.md) describes the limits of a method's call, and how to use the
  same items without `ww_sketch`.
- [A device on your PC](first_device.md) starts the way to a product: the API is a Rust trait there, which the compiler
  checks against the firmware and against every host program.
