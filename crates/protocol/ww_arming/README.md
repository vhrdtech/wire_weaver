# ww_arming

> The trait `Arming`: a program arms a level of a device, whose outputs go safe when its pings stop

An API mounts `Arming` in a trait level that drives something. A program arms the level with an id it drew at random,
pings, and disarms it. When the pings stop, the device writes the safe values the API declares with `#[safe(..)]`.
The code generator binds the trait to those values: a firmware's author writes no handler for it. The device's side is
`ww_device::arming`.

See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture and
[documentation](https://vhrdtech.github.io/wire_weaver) for how to write an API crate.
