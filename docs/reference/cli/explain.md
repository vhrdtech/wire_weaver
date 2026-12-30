---
level: advanced
---

# `ww explain` { #ww-explain }

`ww explain` shows which bits of a buffer hold which value. It prints every field with its place in the buffer, its raw
bits, its type and its decoded value. The lengths, enum [[discriminants]], `Option` flags and padding in between show
too, and a hexadecimal map coloured by field comes first. It helps you check what a device really sends, read a captured frame, or learn the
[wire format](../../serdes/derive.md) on your own types.

```ww
$ ww explain --crate api 'sub_byte(I2cAddress::Ten(0x2A5), 100, -300)'
sub_byte arguments · 4 bytes

0000  d4 b9 2d 40

bits             raw                  field                      type         value
0‥10                                  addr                       I2cAddress   Ten
0                1                      discriminant             u32          1
1‥10             1010 1001 01           0                        ub10         677  0x2a5
11‥17            1100 100             a                          ub7          100
18‥27            1011 0101 00         b                          ib10         -300  0x2d4

28 bits in values, 4 padding or unread
```

## What to explain

The argument `<what>` is a type of the API (`Config`) or the path of a [[resource]]. A path names the arguments of a
[[method]] (`motor.set_speed`, or `--return` for its return value), the value of a [[property]], or the item of a
[[stream]]. The bytes come in hexadecimal (`0a1b2c`, `0a 1b 2c` or `0x0a,0x1b`) or from `--file`. You can also give a
value as a Rust expression, which `ww` encodes first:

```sh
ww explain Config --value 'Config { mode: Mode::Fast, gains: [1.0, 2.5], name: "x", limit: None }'
ww explain 'motor.set_speed(1.5, Dir::Cw)'     # a call: its arguments
ww explain 'motor.limit = 3'                   # a property write
```

## Writing values

A literal takes the type of its field: `5` is a `u16`, a `ub3` or an `f32` as the field says. A value out of range is
an error that names the field (`argument a: 200 is out of range for ub7`). Struct literals (`Name { a: 1 }`, with
`..Default::default()` for the rest), enum variants (`Mode::Fast` or `Fast`), `Some`, `None`, `Ok`, `Err`, tuples,
arrays (`[0; 4]`, `vec![..]`, `b"bytes"`, `0xa102` for bytes), ranges and negative numbers work. The values that
`ww introspect` and `ww observe` print use the same syntax, so you can paste them back.

Quantities go in `q!(..)`: `q!(3300 mV)`, or `q!(1.2e-4 N*m/(rad/s))`, with `*` for `·` and `u` for `µ`, and a string
for other symbols, such as `q!("20 °C")`. The string alone, `"20 °C"`, means the same. A plain number is in the unit
itself.

A [[point]], such as a temperature or a timestamp, is written as it is read, `"20 °C"`, or from the zero of its unit,
`q!(293.15 K)`. A plain number is refused there, as it could mean either.

Into an [`exact_units::Fixed`](../../std_library/units_in_tools.md#a-fixed-in-ww), a quantity converts exactly into its
scale and number type: `q!(5 ms)` into `Fixed<Second, Micro, u64>` is 5000. A quantity that does not convert is an error
that names the type (`not a whole number of µs`, `70000 is out of range for u16`, `6000 is out of 1..=5000`). A plain
number there is the stored number. The same holds for the number of an index and of a [[sequence number]], and an
`IndexFrom1` refuses 0.

## Whole messages

`ww explain request HEX` explains a [[request]] as it goes over the link, envelope and payload. `ww explain event HEX`
explains an [[event]]. `--for PATH` names the [[method]] or [[property]] that it answers, while the data of a [[stream]]
names its stream. `--request` shows the request that a call, a property write or a read is on the wire:

```ww
$ ww explain --crate api 'add(7, -2)' --request
Request Call add · 10 bytes

0000  01 01 00 07 00 00 00 fe  ff 01

bits             raw                  field                      type         value
0‥79                                  ·                          Request
0‥7              0000 0001              seq                      uvlq32       1
8‥15 ↩9l         0000 0001 ↩0001        path                     PathKind::Absolute [1]  (add)
16‥71                                   kind                     RequestKind  Call
16‥19            0000                     discriminant           nib          0
24‥71                                     args                   TailBytes
24‥55            07000000                   a                    u32          7
56‥71            1111 1110 1111 1111        b                    i16          -2  0xfffe

72 bits in values, 8 padding or unread
```

`ww` reads the envelope (the [[sequence number]], the path, and the request or event kind) with the `ww_client_server`
types. It reads the payload inside it by the [[resource]] that the path names. A path through a global trait id shows,
but `ww` does not explain its payload yet. The same holds for multi requests and the property updates of a level.

## Reading the output

Front bits count from bit 7 of byte 0. Lengths and sizes are nibbles that `ww` reads from the back of the buffer, or of
the unsized value that they are in. They show as `↩` with the byte and its half: `↩97h` is bits 7:4 of byte 97,
and `↩97l` bits 3:0. When the bytes do not decode, the tree shows how far it got and where it stopped.

The API comes from the device. Without a device, it comes from the crate that defines it (`--crate PATH`, with
`--trait NAME` when it has more than one), or from a saved bundle (`--bundle FILE`, see
[`ww api save`](api.md#ww-api-save)).

```text title="ww explain --help"
--8<-- "docs/generated/cli/explain.txt"
```
