---
level: advanced
---

# Generic types and aliases

A [generic struct or enum](../serdes/derive.md#generic-types) works in an API with its arguments, in every position:
arguments, return values, [[properties]], [[stream]] items and fields of other types.

## Generic types in an API

```rust
--8<-- "tests/generics_api/src/lib.rs:generic_types"
```

A trait can then use them with concrete arguments, such as `Pair<u8, u16>`, `Window<4>` and `Reading<i16>`.

Generated [[server]] and [[client]] code uses the types as written: `Window<4>`, `ww_si::Timed<ww_si::Ampere>`, or
`TaggedOwned<String>` for a `Tagged<'i, T>` on the owned side. The API model has each generic definition once, with its
parameters, and each use as an instance with its arguments.

`ww_si::Timed<T>` is known from the `ww_si` snapshot, so a device leaves its definition out of its [[introspection]]
data, as for any known type. The [[dynamic client]], `ww` and Python see the concrete types, with the default time point
filled in. They read and write the same bytes as the derived code.

An argument can be a type, an integer or `bool` literal, a `const` item of the crate, a const parameter that is passed
on, or left to the default of the parameter. `Outer<const N: usize>` above passes `N` on to `Window<N>`. The
[evolution rules](../evolution/rules.md#generic-types) say how a generic type may change.

A default can name an associated type of another parameter. In this example, the storage of `Niched` is left out and
filled in from the value:

```rust
--8<-- "tests/generics_api/src/lib.rs:niched"
```

The walker finds the `impl RawValue for Fixed<U, P, T, B>` in the crate of the trait or of the type, and takes its
`type Raw = T` with the arguments of the use. The model then has the same `Niched<.., u8>` as when `u8` is written
out. Such a default needs a concrete argument. In a generic definition of your own, `struct Wrap<V> { n: Niched<V,
Null<0>> }` is refused, because the `impl` isn't known before `Wrap` is used. Write `T` out there.

## Type aliases

A `type` alias stands for what it names, in every position of an API:

```rust
--8<-- "tests/generics_api/src/lib.rs:aliases"
```

Aliases are found like structs and enums: in `lib.rs`, in modules, through `use` imports, renamed ones too, and through
globs, also in other crates. A generic alias puts its arguments where its parameters are, and a const parameter works
too, as in `type Buf<const N: usize> = Window<N>`.

The API model has no entry for the alias itself. The `voltage` [[property]] is a `Quantity<Volt>` there, with the marker
`units::Volt`, and `ww`, the [[dynamic client]] and Python show it that way. A `PhantomData<U>` field takes no bits on the
wire, so it is left out of the definition of a struct, and `U` is a parameter that no field uses.

## Not supported yet

- `char` and maps such as `HashMap` and `BTreeMap`. Use a list of key and value tuples for now.
