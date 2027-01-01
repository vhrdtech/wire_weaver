# can_mcan_hil_slots

This hardware test runs two boards as nodes on one CAN bus, or on two redundant ones, with a schedule. It measures when the slots go out, how long a stop takes to its function, and what happens to the ordinary frames meanwhile.

Both boards run the whole path of a real node: the server of `ww_device`, Chorus with discovery and the time of the bus, `McanHold` with `MaxAge`, `McanSlotTimer` on TIM3, and a `StopReceiver`. The bus API is in `bus_api`. Its schedule gives each board two slots every 10 ms, one for an angle and one for a torque. The task that sets both values runs in an interrupt executor, above the server and below the interrupts of the CAN bus, as the control loop of a drive does.

The values have 2 bytes, so the frame of a slot has 6 bytes. The API uses the role `Joint` of `tests/chorus_bus_api`, because a new role needs an id in the `ww_global` ledger.

## Boards and wiring

| Board | Chip | FDCAN1 | Node id | Rank |
|-------|------|--------|---------|------|
| B129A | STM32G0B1, 64 MHz | PD1, PB8 | 1 | 0 |
| B135B | STM32H725, 128 MHz | PB9, PB8 | 2 | 1 |

Connect both to one bus with 120 Ω at each end. The B135B gives the bus its time, so the slots need both boards.

The build `two_buses` needs a second bus. It is one wire without transceivers, with a pull-up of 220 Ω to 3.3 V and a common ground:

| Board | Controller | TX, open drain | RX |
|-------|------------|----------------|----|
| B129A | FDCAN2 | PB6 | PB5 |
| B135B | FDCAN3 | PG9 (J203 pin 3) | PD12 (J203 pin 4) |

The B135B ties PB3 to PG9 and PA7 to PD12, so the firmware makes PB3 and PA7 analog first. It stops with a panic when a TX of the second bus is push-pull. This wire has carried CAN FD at 500 kbit/s and 2 Mbit/s between the two boards, with the data phase sampled at 75 %.

## Running it

Run these commands in this directory, one for each board. They replace the firmware of the board.

```sh
PROBE_RS_PROBE=VID:PID:SERIAL cargo b129a
PROBE_RS_PROBE=VID:PID:SERIAL cargo b135b
```

The bus runs at 500 kbit/s and 2 Mbit/s. Eight features change the build. Use the same `fast`, `redundant`, `two_buses` and `one_wire` on both boards:

- `--features fast` runs the bus at 1 Mbit/s and 4 Mbit/s.
- `--features redundant` puts the one bus behind a `RedundantCan`, to measure its critical sections. Frames that wait at a bus-off are dropped then, as on a node with several buses.
- `--features two_buses` adds the second bus, and turns `redundant` on. Every slot and every stop goes out on both buses. The B129A gives the buses their time. It can't be combined with `fast`, because the wire was not tested above 2 Mbit/s.
- `--features one_wire` uses only that second wire, on FDCAN2 of the B129A and FDCAN3 of the B135B. An error injector on the wire then reaches every frame. It can't be combined with `two_buses` or `fast`.
- `--features slot-servo` lets the start offset of the slots set itself by the timestamps of their frames. It begins with the `start_ahead` of the board. Each second, `start offset` shows the present value of each bus.
- `--features slot-dma` has a timer and DMA start the frames of the slots, on each bus with a channel of TIM3 and one of DMA1. `slots started by DMA` counts them for each bus. `arming the DMA` shows what the driver answered when it was asked for that. The interrupt of a slot comes after the start, and starts only the frames that the DMA didn't.
- `--features start_ahead_0` begins with a `start_ahead` of 0. Without `slot-servo` it stays 0: the smallest distance between a frame and its slot is then the `start_ahead` for the board.
- `--features trace` times each critical section and each handler. It takes about a sixth of the time of the STM32G0B1 at full load, so take all other numbers from a run without it.

A line per topic comes each second, with the smallest and the largest value of that second. The totals with their histograms come every 10 s.

## Commands

The firmware reads single characters from RTT down channel 0:

| Key | Effect |
|-----|--------|
| `2` to `8` | Short the bus for 20 to 80 ms (B135B only). With two buses, the first one |
| `t` | Print the totals at the next second |
| `r` | Start the times and histograms again; the counts go on |
| `l` | Turn the ordinary traffic of this board on or off |
| `s` | Turn the stops of this board on or off |
| `?` | Print the keys |

Whether `probe-rs run` passes the keyboard on to the channel is not tested. If it doesn't, use another RTT client that writes to down channel 0.

## The short

The relay K501 of the B135B is latching, a Kemet EE2-5TNUH-L with two coils. In `vb135_fdcan_iso_usb_fw`, `b135_fw/src/can.rs` names the coils `term_en` (PC13) and `term_dis` (PE4), and `b135_fw/src/can/termination.rs` pulses them for 20 ms (`TERM_PULSE_MS`). On this bench, the contact is wired to short CAN_H to CAN_L: PC13 makes the short and PE4 opens it.

**Check this wiring first.** On a board without it, the contact switches the termination, and the keys `2` to `8` make no short.

The firmware makes a short on command only. The pulse that opens the relay starts 80 ms after the start of the short at the latest, and ends within 100 ms. The relay is also opened at each start before the clocks are set, after a panic, and after a fault. A watchdog resets the board when the tasks stand still for 50 ms. In one case a short is longer than 100 ms: when an interrupt never returns during it, only the watchdog ends it, after up to about 130 ms and the pulse.

## What is measured

- **Slots:** the start of each frame on the wire against the table, in the shared time of the bus. The own frames have the stamps of the TX event FIFO, those of the other board the receive stamps. The histogram has steps of 5 µs.
- **Timer to TXBAR:** from the match of TIM3 to the return of the driver, which writes `TXBAR` shortly before. The frame is in the controller by then, unless its preparation came late. The STM32H725 counts with `CYCCNT`. The STM32G0B1 has no such counter, so SysTick counts there at the clock of the CPU. Wake-ups that the timer raises by software are counted apart.
- **Critical sections** (with `trace`): the longest one of each part of the firmware, measured in the implementation of `critical-section`. The part `frames` is the interrupt that empties the RX FIFO, and `move` takes one held frame out of the controller or gives it back. No section should copy more than one frame. Two addresses tell where the longest one began: `addr2line -i` finds the function for one of them. Code that masks the interrupts without that crate isn't seen.
- **Handlers** (with `trace`): the longest run of each interrupt handler, with all that interrupted it. The one of the time driver is missing, because it belongs to embassy.
- **Before the latest one** (with `trace`): the last 24 sections and handlers before the latest slot timer and before the stop that took longest, with their times before it. Each list is printed once, when a later one came. Many sections in a row point at interrupts that don't get in between. A gap without an entry points at something that this firmware doesn't measure.
- **Cost of a call:** the cycles of single calls of canzone, for three frames in a row, measured once before the bench starts and printed with the keys. A call that takes far longer than the copy of 64 bytes waits for the controller.
- **Stop to function:** from the start of the stop's frame to the first line of the function, so it contains the frame itself. The start of the output names the typical length of that frame. Each board sends a stop every 100 ms, each time at another moment of the cycle.
- **Bus-off:** the number, each change of how the values go out with its cause, gaps of more than 15 ms between the own slots, and on the B135B the time from the pulse that opens the relay to the next slot.
- **From the other board:** how many values of its slots and how many of its stops are missing. The values have a number of their own, so this needs neither timestamps nor the time of the bus. A value that the sender measured but had to leave out (`empty`, `skipped` or `not sent` there) is missing too, and so is one that went out as an ordinary message. The stops are counted by the transfer count when their function runs. A reset of the other board can add a wrong number once.
- **Two buses:** bus-off, slots sent and received, gaps and offsets come for each bus. For both together, the first copy of each slot is compared with the table. `on no bus` counts the cycles without a copy, and `not on all` the slots that only one bus carried. `stop to function` counts from the copy that called the function. The totals show the health that `RedundantCan` gives each bus.
- **Task of the server:** how long it handled a message, sent a value or a split message, and let the other tasks run, each with a histogram in steps of 5 ms (in the totals only). It reads no received frame meanwhile. When one of them takes longer than about 40 ms, the 8 places for slots are full.
- **Ordinary frames:** each has a number. The receiver counts missing, repeated, and reordered ones.

To check `slot-servo`, run it once with `start_ahead_0` and once without. Turn the stops off for it. The offset rises by 1 µs after 32 slots that found the bus idle, so 12 µs take about 2 s. After that, both runs must show the same `start offset`, to 1 or 2 µs. An own slot that starts before its time in the table lowers the offset at once, so that must stay rare. All buses of a board are started by the smallest of their offsets.

To check `slot-dma`, compare `slots started by DMA` with the count `sent` of the slots. Without stops both rise by the same number. The offset of the slots must stay the same with the ordinary traffic on and off (`l`), and with two buses on both of them. With the stops on, a stop shortly before a slot takes the frame back from the DMA, so a few slots are started by the interrupt. `timer to TXBAR` has only those. When some slots are missing, `arming the DMA` says why: `another frame in the way` is no fault, as the driver arms the frame when that one has ended. With `too late`, the preparation ended after the time of the start, so the CPU had too much to do. `refused` is for a frame that was not prepared, or a start that was only a few µs away.

The B135B runs at 128 MHz, slower than its product firmware. Its times in cycles of the CPU are therefore upper limits.

## A good result

Turn the stops off on both boards with `s`, wait some seconds, and start the times again with `r`. Then:

1. No event says that the values go out as ordinary messages.
2. The own slots start 0 to 32 µs after their time in the table. 32 µs is `LATE_START`: the table has that much room before each frame, and a slot given to the driver later counts as `late`.
3. The slots of the other board are at most 20 µs further off on both sides. 20 µs is `CLOCK_LIMIT`, how far a clock may be off.
4. The counts `missing`, `doubled`, `late`, `empty`, and `skipped` don't rise.
5. `restarts`, `refused`, `lost stamps`, and the lost stops and slots of the RX queue stay 0. Lost ordinary frames mean that `RX_FRAMES` is too small for the traffic. `late levels` stays 0 too. If it rises, the 10 µs for an empty TX FIFO are too short.
6. For the ordinary frames, `repeated` and `reordered` stay 0. `missing` rises no faster than `dropped by the sender`, which counts values that waited longer than 10 ms.

With the stops on, a stop in a block of slots delays the slots after it by up to its own frame. Their count is `delayed`. The largest time of a stop is above the smallest one by about the longest critical section.

After a short of 50 ms (`5`), both boards count at least one bus-off. The driver waits 10 to 200 ms before it returns to the bus, longer while the short stays. The slots start again without a reset, and the event with the gap tells after how long.

With `two_buses`, a short of the first bus must cost nothing. Turn the ordinary traffic off with `l` for the first try. After each short on the B135B:

1. `bus-off` rises for bus 1 and stays 0 for bus 2.
2. `missing` for angles, torques and stops from the other board stays the same on both boards.
3. No event says that the values go out as ordinary messages. The gaps of bus 1 rise, those of all buses at once don't.
4. `not on all` rises by about the slots of the short and of the wait before bus 1 comes back.

RM0468 Rev 3 names a timestamp input for FDCAN1 of the STM32H725 only. The firmware therefore compares the timestamp counter of the second controller with TIM3 at the start, and says whether it has timestamps. Without them on the B135B, its slots on bus 2 are counted as sent but have no offset, and its first copies and gaps are those of bus 1 only. The B129A needs them on both buses, or it can't give the time and no slot goes out.

A step of the shared time, for example after a reset of the board that gives the time, makes single values far off the table. Start the times again with `r` after it.

The values are measured 1 ms before the frame of the first slot is prepared, in a task below the interrupts of the CAN bus. When these take longer than that, the slot stays empty and goes out on no bus. Each second, `wake-up to values` tells how long the task took, and `too late for the first slot` how often it took too long. The totals count the empty slots as `empty`.

`dropped` also counts every slot from before another board is on the bus, as nobody acknowledges those.

## Results

Both boards were on one bus at 500 kbit/s and 2 Mbit/s with the bus full. `SlotStart` had a `wake_ahead` of 40 µs, and a
`start_ahead` of 12 µs on the B129A and 7 µs on the B135B. To find the `start_ahead` of a board, run with 0 first and
take the smallest distance between a frame and its slot.

| Result | B129A, STM32G0B1 at 64 MHz | B135B, STM32H725 at 128 MHz |
|---|---|---|
| Slots that start 0 to 4 µs after their time, with `SlotStart` | 94 % | 99 % |
| The other slots, behind a stop, or an ordinary frame before both boards use their slots | up to 0.5 ms late | up to 0.5 ms late |
| Latest slot in a run without stops | 102 µs late | 16 µs late |
| Start of the slots without `SlotStart` | 12 to 15 µs late | 7 to 11 µs late |
| Stop to function at 500 kbit/s and 2 Mbit/s, 147 µs of it the frame | 171 to 225 µs | 165 to 214 µs |
| Stop to function at 1 Mbit/s and 4 Mbit/s | 95 to 149 µs | 89 to 130 µs |

After a short of 20 to 80 ms, the slots were back within 9 to 39 ms.

With `two_buses`, also at 500 kbit/s and 2 Mbit/s with both buses full:

| Result | B129A, STM32G0B1 at 64 MHz | B135B, STM32H725 at 128 MHz |
|---|---|---|
| Slots whose first copy starts 0 to 4 µs after its time | 90 % | 94 % |
| Start on bus 2, most slots | 20 to 29 µs after its time | 10 to 19 µs after its time |

- In an hour, bus 1 was shorted five times for 30 to 80 ms. None of about 72,000 stops was lost, and every slot of the
  shorts arrived on bus 2.
- The overloaded STM32G0B1 left 0.13 % of its slots empty in that hour, because its values came too late. The STM32H725
  left 0.003 %.
- With two buses the STM32G0B1 needs a lead of 400 µs. With the default of 300 µs, its second slot started about 25 µs
  late: preparing the slot on both buses took too long.

An STM32G0B1 at 64 MHz can't read every ordinary frame of a full bus.
