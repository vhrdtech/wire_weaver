---
level: advanced
---

# Generic types and aliases

A [generic struct or enum](../serdes/derive.md#generic-types) works in an API with its arguments, in every
position. It can be an argument, a return value, a [[property]], a [[stream]] item or a field of another type.

## Generic types in an API

```rust
--8<-- "tests/generics_api/src/lib.rs:generic_types"
```

A trait can then use them with concrete arguments, such as `Pair<u8, u16>`, `Window<4>` and `Reading<i16>`.

Generated [[server]] and [[client]] code uses the types as written: `Window<4>`, `ww_si::Timed<ww_si::Ampere>`, or
`TaggedOwned<String>` for a `Tagged<'i, T>` on the [[owned]] side. The API model has each generic definition once, with its
parameters, and each use as an instance with its arguments.

The `ww_si` [[snapshot]] holds `ww_si::Timed<T>`, so a device leaves its definition out of its [[introspection]]
data, as for any known type. The [[dynamic client]], `ww` and Python see the concrete types, with the default time point
filled in. They read and write the same bytes as the derived code.

An argument can be a type, an integer or `bool` literal, or a `const` item of the crate. It can also be a const
parameter that the type passes on, or it can be left to the default of the parameter. `Outer<const N: usize>` above
passes `N` on to `Window<N>`. The
[evolution rules](../evolution/rules.md#generic-types) say how a generic type may change.

A default can name an associated type of another parameter. In this example, the storage of `Niched` is left out and
filled in from the value:

```rust
--8<-- "tests/generics_api/src/lib.rs:niched"
```

The code generator finds the `impl RawValue for Fixed<U, P, T, B>` in the crate of the trait or of the type, and takes its
`type Raw = T` with the arguments of the use. The model then has the same `Niched<.., u8>` as when `u8` is written
out. Such a default needs a concrete argument. In a generic definition of your own, the code generator refuses
`struct Wrap<V> { n: Niched<V, Null<0>> }`, because it can't know the `impl` before `Wrap` is used. Write `T` out
there.

## Type aliases

A `type` alias stands for what it names, in every position of an API:

```rust
--8<-- "tests/generics_api/src/lib.rs:aliases"
```

The code generator finds aliases as it finds structs and enums. It looks in `lib.rs` and in modules, and follows `use`
imports, renamed ones too, and globs, also into other crates. A generic alias puts its arguments where its parameters
are. A const parameter works too, as in `type Buf<const N: usize> = Window<N>`.

The API model has no entry for the alias itself. The `voltage` [[property]] is a `Quantity<Volt>` there, with the
[[unit marker]] `units::Volt`, and `ww`, the [[dynamic client]] and Python show it that way. A `PhantomData<U>` field
takes no bits on the wire. The model leaves it out of the definition of a struct, and `U` becomes a parameter that no
field uses.

Generated code names a type as the model has it, by the crates its definitions are in. Where the crate generating the
code can't name one of them, it uses an alias the source wrote instead. An API crate that writes
`sw_types::SessionTime`, an alias of `ww_si::origins::UnixMicros<u64>`, needs no dependency on `exact_units`, where
`Point` and `Micros` are defined. The alias must be `pub` and reachable from other crates.

## Not supported yet

- `char` and maps such as `HashMap` and `BTreeMap`. Use a list of key and value tuples for now.

The next page, [Bounded values](bounded_values.md), caps the length of a list or a string and the range of a
number.
