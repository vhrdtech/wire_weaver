---
level: basic
---

# Story 05: two cables

The rover's mast is held down by a burn wire, and so is the hopper's cradle. Heating a burn wire releases the part, and
it works only once. The command that fires it must therefore arrive, although a cable can break at any moment.

A hand-made protocol would send on one cable and switch to the other when the answers stop. The command that was on the
way at the break is then lost. If the sender repeats it, the device may run it twice, and every caller has to handle
both cases.

WireWeaver sends every frame on both cables and takes the first copy. This is [redundant CAN](../transport/redundant_can.md).

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/redundant_can_break.svg"
<figcaption>Bus 1 is the first cable. While it is broken, bus 2 delivers every frame.</figcaption>
</figure>

## The API

The API says nothing about cables. It is the one that a board on a single cable would have.

```rust
--8<-- "stories/05_two_cables/api/src/lib.rs:api"
```

`burn` returns whether the wire fired now, so a second command for the same wire is harmless. The board keeps the wires
it fired:

```rust
--8<-- "stories/05_two_cables/src/device.rs:handlers"
```

## The cables

Only the setup of the link names the buses. The board gives every CAN driver to one `RedundantCan`:

```rust
--8<-- "stories/05_two_cables/src/device.rs:cables"
```

The server then runs on its two halves as it would run on one controller:

```rust
--8<-- "stories/05_two_cables/src/device.rs:server"
```

## A cable breaks during a command

The rover's computer is on both cables too, and it makes the calls. The program on your PC simulates both boards. A
real PC would see one bus: it joins one cable, or it reaches both through a board such as this computer.

The computer makes the call as usual, while the program cuts a cable 50 µs after the start. The frame is still on the
wire at that moment.

```rust
--8<-- "stories/05_two_cables/src/mission.rs:cut"
```

The call is answered, because the other cable brought the request and took the reply. The program then mends the cable
and cuts the next one. The wires fire once each, and the board counts two.

## Run it

```console
cargo run -p story_05_two_cables
```

The test in `stories/05_two_cables/tests/it/main.rs` runs the same story with two cables and with three.

## What it costs

Two buses take 8.2 KB of flash and 0.9 KB of RAM more on a Cortex-M0+ at `fw-z`, and every frame is handled once per
bus. A board on one cable pays nothing.
