---
level: nomicon
---

# Fields in padding bits

A type has padding before a field aligned to a nibble or a byte. The writer always fills it with zero bits, and the reader skips it. So a new field can take such bits without moving anything, and the checker allows it when three conditions hold.

## The conditions

A new field of any type, `Unsized` or not, can take padding bits anywhere between the old fields if:

1. none of the old fields moves and the size doesn't change: the new field only takes bits that were padding,
2. all zero bits are a valid value of it, as that is what it reads from old data. Such types are `bool`, numbers, arrays and non-`Unsized` structs of them, and an enum without data that has a variant with [[discriminant]] 0,
3. it is fixed size (not `UNib32`, `Option`, an enum with data, an `Unsized` type, ...).

The checker matches old fields by name. Where padding is depends on the bit offset the type starts at.

## An unsized type

An `Unsized` type always starts at a byte boundary, so its padding is always in the same place. This is the type as released, and with a field in the seven bits after `enabled`:

```rust
--8<-- "tests/checker_padding/src/lib.rs:v1"
```

```rust
--8<-- "tests/checker_padding/src/lib.rs:v2"
```

The test [`tests/checker_padding/src/lib.rs`] writes both and reads them back:

```text
--8<-- "docs/generated/checker/padding_bytes.txt"
```

- The first two lines are the same bytes: `spare` takes bits that were padding, written as zeros.
- A new reader reads the old bytes and gets `spare` as 0.
- An old reader skips `spare` when it is set. The third line is `enabled` and `0x55` in one byte, `d5`.

An `Unsized` type can gain fields with `#[default]` at the end as well, in the same version. Bits after its last field are not free though: the type writes the lengths of variable-size fields there.

## A packed type

`shrink_wrap` packs `final_structure`, `self_describing` and `sized` types tightly into their parent. They can't grow at the end, and they can start at any bit inside the parent. The checker therefore requires that the new field fits for every start offset:

```rust title="sketch: a sized type"
#[derive_shrink_wrap(sized)]
pub struct S {
    pub a: u8,
    pub f: bool,
    // 7 bits of padding before `b`, wherever S starts, as `a` is byte-aligned
    #[since = "w1.1"]
    pub g: u3, // added in w1.1, reads as 0 from old data
    pub b: u8,
}
```

Without `a`, the padding before `b` is 7 bits if `S` starts at a byte boundary, but none if it starts at bit offset 7. The checker then refuses `g`.

- Padding after the last field is never free: whatever follows the type in its parent starts right there.
- `shrink_wrap` doesn't pad enum variants with data to the same size, so there are no free bits after a shorter variant either.

The unit tests `sized_struct_fields_in_padding` and `unsized_struct_fields_in_padding` in `wire_weaver_evolution` hold every case, with the messages the checker prints. The [[client]] uses the same rules when comparing its API with a device's.
