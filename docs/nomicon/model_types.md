---
level: nomicon
---

# Types and values in the model

Besides the API's structure, the model describes the data types that cross the wire, and it can hold a value of
such a type. A [[dynamic client]] decodes wire bytes into a `Value` by walking a `Type`, without any Rust type for the API
at hand.

## Type

`Type` has every shape a value on the wire can have. It is written with a `unib32` [[discriminant]].

```rust title="sketch: Type, docs left out"
pub enum Type<'i> {
    Bool,
    NumericAny(NumericAnyType<'i>),
    OutOfLine { type_idx: UNib32 },
    Flag,
    String,
    Vec(RefBox<'i, Type<'i>>),
    Array { len: Length, ty: RefBox<'i, Type<'i>> },
    Tuple(RefVec<'i, Type<'i>>),
    Struct(ItemStruct<'i>),
    Enum(ItemEnum<'i>),
    Option { some_ty: RefBox<'i, Type<'i>> },
    Result { ok_ty: .., err_ty: .. },
    Box(RefBox<'i, Type<'i>>),
    Range(..), RangeInclusive(..),
    MaxLen { max_len: Length, ty: .. },
    Instance { type_idx: UNib32, args: RefVec<'i, GenericArg<'i>> },
    Param(UNib32),
    Series(RefBox<'i, Type<'i>>),
}
```

| Variant | Is |
|---|---|
| `NumericAny` | Any `ww_numeric` number type: integers, floats, odd widths, scaled numbers. A [[Fixed]] is a number with its unit and bounds. |
| `OutOfLine` | A reference into `ApiBundle::types`: how recursive and shared types stay out of the tree. |
| `Flag` | A [`#[flag]`](../serdes/showcase_flags.md#moving-a-flag-next-to-other-small-fields) field, a presence bit moved next to other small fields. It marks a named field and is never in a value. |
| `MaxLen` | A string or a vector with a bound. Same bytes as without, a longer value is an error. |
| `Instance`, `Param` | A generic struct or enum used with arguments, and a type parameter inside its definition. |
| `Series` | A list written column by column. |

An `Array` or `MaxLen` length is a `Length`: a number, or a const parameter of the generic definition it is in.

## Structs, enums and fields

A struct or an enum has an `ItemStruct` or `ItemEnum`. Each holds:

- `size`: the same [size assumption](../serdes/size_assumptions.md) that `#[derive_shrink_wrap]` picks.
- `crate_idx`, `docs` and `ident`.
- `generics`: type and const parameters, empty unless the definition is generic.
- The fields, or the representation and the variants.

A struct also records `sparse` (every field is an `Option` written as a slot) and, rarely, `transparent`, which
a dynamic decoder needs to read its bytes. A field is:

```rust
--8<-- "crates/model/ww_self/src/lib.rs:field"
```

The two `#[flag]` lines are how the model itself uses the technique it describes: the presence bits of `since`
and `default` sit next to each other, as `ww_version::Version` does.

An `ItemEnum` also says what a reader does with a variant it doesn't know, in `future_version`: a catch-all variant,
`Unknown` by default, or `Off` for `no_future_version`. A signature leaves it out, so a kept definition has it in [a
file of its own](checker_dependency_changes.md#what-the-bytes-leave-out-evo-111). The [[evolution checker]] lets you append a variant only to an
enum with the catch-all. The dynamic decoder reads a newer variant as `<unknown N>` where there is a catch-all, and
fails where there is not.

## Value

`Value` is a value matching some `Type`:

```rust title="sketch: Value"
pub enum Value<'i> {
    Bool(bool),
    Numeric(NumericValue),
    String(&'i str),
    Vec(..), Array(..), Tuple(..),
    Struct { fields: FieldsValue<'i> },
    Enum { variant: &str, fields: FieldsValue<'i> },
    Option(..), Result(..),
    Range(..), RangeInclusive(..),
    Opaque(RefBox<'i, Opaque<'i>>),
}
```

`Opaque` is for a value whose type reaches a definition this host doesn't have: the payload as received, with what
names the definition. The dynamic decoder makes one so that the rest of the value can still be shown. A device
never sends one, and the dynamic serializer refuses to send one.

A struct's or enum's fields are `FieldsValue`: named, unnamed or none.
