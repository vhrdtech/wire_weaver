# ww_can_schedule

> The table of a time-triggered CAN schedule and the time a CAN frame takes, for firmware consts and hosts

The nodes of a bus with a schedule send at set times of the shared clock. `Plan` is what the bus API declares: the
period, the slowest bit rates, and the items with the groups that publish them. From it a `const` computes the
`ScheduleTable`: a slot for every value, the hold before the slots, the reserve after them and the free time. Every
node and every host compute the same table, and its hash shows when two differ.

`frame_time` tells how long a CAN or CAN FD frame is on the bus at most. All of it is `no_std`, needs no allocator and
runs in a `const`.

Most users never name this crate: `schedule!` in a `#[chorus_bus]` root makes the plan, and `ww_chorus::schedule`
holds the types. See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture.
