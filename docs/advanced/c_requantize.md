---
level: advanced
---

# Requantize in C

`sw_requantize.h` and `sw_requantize.c` convert a stored number to another scale and storage, with a named rounding
and overflow policy. They give the same number as Rust's `exact_units::Requantizer` and the typed
`Fixed::requantize`, bit for bit (see [Rounding and overflow](../std_library/rounding.md)). They don't need the
reader and writer, and nothing from libc beyond `<stdint.h>`, `<stdbool.h>` and `<string.h>`.

The factor is the source scale over the target scale. The host works it out, as typed Rust does at compile time,
and the C code takes it as constants. An exact ratio is `num / den`, with two 64-bit halves each. A factor that isn't a
fraction of integers (π, a half exponent) is the fixed point `m * 2^shift` of `Magnitude::fixed_point()`.

`shrink_wrap_c::requantize::CFactor::of(&magnitude)` computes these constants. `c_initializer()` writes them as C.
This example converts millivolts in an `int16_t` to decivolts in an `int8_t`, rounded to the nearest with ties to
even:

```c
--8<-- "crates/device/shrink_wrap_c/tests/book/requantize.c:factor"
```

```c
--8<-- "crates/device/shrink_wrap_c/tests/book/requantize.c:convert"
```

The program prints the converted number:

```text
--8<-- "docs/generated/c/requantize.txt"
```

The conversion of integers is exact in 128 bits, whatever the storages: sign and magnitude sit in two 64-bit
halves, with no `__int128`. Two policies steer it:

| Policy | Values |
|---|---|
| rounding | `SW_ROUND_TRUNCATE`, `_FLOOR`, `_CEIL`, `_NEAREST_EVEN`, `_NEAREST_AWAY` |
| overflow | `SW_OVERFLOW_CHECKED` (`false`, no value), `_SATURATE`, `_WRAP` |

With a float on either side (`SW_NUM_F32`, `SW_NUM_F64`), the code works the product exactly from the float's bits.
It rounds once by the same policy, never through a float multiply. For example, 2147483647 into an f32 is 2147483520
truncated and 2147483648 to the nearest. Past the largest finite float, saturating gives that float and wrapping
gives an infinity. With `SW_NO_F64` only integers are available.

The C conversion decides the policy at run time. For a hot path on a small MCU, the typed Rust conversion is
therefore cheaper: it fixes the constants and the policy at compile time.

This ends the types chapter. The next chapter, The API in depth, starts with [methods](../api/methods.md): what a
call carries, and the ways a [[handler]] can answer it.
