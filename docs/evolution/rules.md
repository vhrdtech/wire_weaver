---
level: advanced
---

# Rules for data types

Every rule of this chapter answers two questions about a change of a type:

1. Can each version still read what the other one writes? If not, the change breaks the wire and needs a new
   [[wire line]].
2. Does Rust code written against the old crate still compile? If not, the change breaks the crate and needs its
   breaking position bumped.

A change that passes both is an addition: a new wire revision and the crate's compatible bump, as
[Versions and `#[since]`](versions.md#which-bump-a-change-needs) shows. The [[evolution checker]] applies every rule
here for you. This chapter tells you why it says what it says, so that you can plan a change before making it.

The short version: add at the end, with a default. Don't remove, reorder or retype what devices already have. A
change of meaning is a break even when the bytes stay the same.

## Unsized types

A struct or an enum is **unsized** by default. Its size is written next to it on the wire, and that small overhead
buys every kind of growth below. Stay with unsized types unless every byte counts; [Size
assumptions](../serdes/size_assumptions.md) explains the others.

**Fields can be appended.** A new field with `#[default = ..]` can go at the end of a struct or of an enum's struct
variant. Old data reads as the default, and old readers skip the new field, as [Evolving
types](../serdes/derive.md#evolving-types) shows byte by byte. Any field type works. An `Option<T>` takes
`#[default = None]`, and a `Vec<T>` or `String` an empty default. A bit-sized field may land in the [[padding]] of
the old data's last byte, so it reads as zero.

**Fields can fill padding.** A new field of known size can take padding bits between old ones if it moves no other
field. [Inside the checker](../nomicon/checker_padding.md) gives the exact conditions.

**Variants can be appended.** A new enum variant can go at the end. An older reader takes it as the enum's
catch-all, the [`#[future_version]` variant](../serdes/derive.md#enum-variants-from-a-newer-version), which every
unsized enum has unless it says `no_future_version`. Without a catch-all, an older reader fails on the new variant,
so the addition breaks the wire. A variant inserted before others, or a reordering, moves variants to other
[[discriminants]] and always breaks.

**Names can change, positions can't.** A field or variant can be renamed, since the wire knows it by position.
Renaming still breaks Rust code, and Python and `ww` scripts that name it change with it.

**Variants are never removed.** Rust code naming the variant breaks, so the crate takes a breaking bump. With a
catch-all the wire stays readable: a reader of the new version takes an older writer's value as the catch-all. So
the [[wire version]] needs no bump of its own. Without a catch-all the removal also breaks the wire.

A type that only the removed variant used can leave with it, on the same terms: a new reader takes the variant as the
catch-all and never reads what was in it. A removed type with any other way onto the wire breaks the wire. That is one
that a trait, a settings group, or a type that stays uses, and one that nothing in the crate uses, since other crates
may.

The answer to a removed request is such a type: only its documentation says that it belongs to the variant. The crate
says it in its `Cargo.toml` instead:

```toml title="sketch: Cargo.toml of a crate without ExtendedKind::Hold"
[package.metadata.wire_weaver.removed_with]
"ExtendedKind::Hold" = ["HoldGranted", "HoldState"]
```

`ww api check` refuses an entry whose variant or type is still there, that no saved snapshot knows, or whose type
something else used too. The enum needs its catch-all. Keep the entry as long as a saved snapshot has the variant,
because checking the snapshots against each other reads it. A crate with several API roots has no such entries.

### The last number of an enum

Every variant of an enum has a number on the wire, its [[discriminant]]. The width of `ww_repr` decides how many numbers
there are: 16 for `u4` and `nib`, 256 for `u8`. Once every number is given out, the enum can't get another variant, and
a wider `ww_repr` breaks the wire. An enum with `ww_repr = unib32` doesn't have this limit.

The way out is to keep the last number for a variant that carries an enum of its own. Every later variant goes into
that second enum:

```rust
--8<-- "crates/model/ww_api/tests/full_enum.rs:extended"
```

The number can only be saved before the version that gives it away is published. So `ww api check` warns when an ordinary
variant takes the last number and the [[snapshot]] doesn't have it yet. The warning never changes the verdict. It stays
quiet in these cases:

* **The last variant can grow.** Its only field is an enum, directly or in a `RefBox`, that has a
  [catch-all](../serdes/derive.md#enum-variants-from-a-newer-version) and free numbers, or a last variant that can grow
  in turn. The name of the variant doesn't matter: an `Extended` variant without fields, or with an enum that can't
  grow, still gets the warning. The checker can't know what the carried enum is for. An error enum in the last variant
  counts as well, so check such a variant yourself.
* **The snapshot has the number already.** A published number can't be taken back.
* **The enum is new and small.** An enum that isn't in the snapshot got all its numbers at once. With one or two bits,
  its two or four variants are most likely the whole set, such as open and closed. From three bits on, a new enum gets
  the warning when all its numbers are taken.
* **The enum is full on purpose.** The attribute `#[full_enum("reason")]` says so, and the reason is required:

```rust
--8<-- "crates/model/ww_api/tests/full_enum.rs:full"
```

A weaker note tells when a new variant leaves few numbers free. Few means at most an eighth of all numbers, and never
more than eight: one for `u3`, two for `u4`, and eight for `u8`. That leaves room for the `Extended` variant and one or
two more. There is no such note for `u1` and `u2`, where almost every new variant would cause one.

A check with `require_current` compares with the previous version's snapshot. There the warning repeats until the next
version, also after the number is in the current version's snapshot.

### Tuple structs, tail sizes and series

Three more kinds of field follow the rules of unsized types too:

* A **tuple struct** goes by position like any struct: new fields only at the end, with defaults. Naming the fields of
  a tuple struct keeps every byte, but the model then describes another type, which the checker reports as breaking.
* A **`TailSize<N>`** field is part of the layout. Adding, removing or moving it, or changing `N`, breaks the wire;
  the fields after it evolve as usual.
* A **[`Series<T>`](../serdes/series.md)** field is appended like a `Vec<T>`, with `#[default = Default::default()]`.
  Swapping it for a `Vec<T>` changes the bytes and breaks.

## Final, self-describing and sized types

A `final_structure`, `self_describing` or `sized` type is packed tightly into its parent, without a size of its own,
so it can't grow at the end. Three changes remain:

* `sized` can become `self_describing` and back. Neither gets a size slot from its parent, so the bytes are the same.
* A new field of known size can fill [[padding]] bits, under the same conditions as above.
* A field or variant can be renamed, keeping its position.

A `final_structure` enum can still take new variants when it has a catch-all written out. An older reader reads the
newer variant's [[discriminant]] as the catch-all, but it can't skip that variant's fields. Everything after the
enum in the same value is then unreadable, and the protocol has to recover around it. The `StreamCodec` enum of
`ww_client_server` is such an enum: it names how a [[stream]] compresses its items. A host that reads an unknown
`StreamCodec` closes the stream and opens it again uncompressed, which it can read whole.

## Maximum lengths

A [`MaxLen<T, N>`](../advanced/bounded_values.md#bounded-lists-and-strings-maxlent-n) has the same bytes as `T`, so a bound never
changes the wire. It changes which values a reader accepts: a longer one is an error, never truncated. Whether a
change is compatible depends on what the old version writes:

* **Raising or removing a bound** (`MaxLen<T, 64>` to `MaxLen<T, 256>` or plain `T`) is compatible: everything the
  old version writes is still read. The checker lists it as `max length raised`. A new host that sends a longer value
  to an old device gets an error reply, the same as for any argument the device refuses.
* **Lowering or adding a bound** breaks: values the old version may write no longer fit, and nothing on the wire tells
  the old version so.

## Units, scales and wrappers

The trickiest changes keep every byte and still break. A [`transparent`](../serdes/derive_reference.md#transparent)
struct is exactly its one field on the wire, and [[Fixed]] is one: a number `T` with its unit, scale and [[bounds]] in the
type. The checker compares such a type by what it means, not only by its bytes:

* **`T` to a wrapper of `T`, or back** keeps the bytes and is compatible. A field `shared_us: u64` that becomes
  `shared: Fixed<Second, Micro, u64>` is reported as `u64 -> Fixed<Second, Micro, u64, Unbounded>, same bytes`.
* **A different unit or scale** breaks, although the bytes stay. A reader of the old version would take milliseconds for
  microseconds. Two names of the same scale are the same, so `Milli` to `Pow10<-3>` is compatible.
* **A wider or narrower `T`**, such as `u32` to `u64`, breaks as for plain numbers.
* **`Quantity<U>` to `Fixed<U, ..>`** breaks: a `Quantity` sends its [[prefix]] and number type with every value, a
  `Fixed` only the number. It is the intended move for values whose prefix never changes, so plan it for a new line.

[Units by meaning](units_by_meaning.md) shows how the checker compares units, scales and [[origins]] by value. The rule
holds for every generic type, not only `Fixed`: a type parameter that no field uses gives the bytes a meaning. Such a
parameter with a definition in the model, such as a unit, is compared by that definition. Any other one is compared
by name, so `Count<Apples>` to `Count<Pears>` breaks.

## Bounds

A bound such as `Range<1, 16>` doesn't change the bytes either, but a reader refuses a value outside it before any
[[handler]] runs. So a bound is part of the contract, and any change of it breaks one side:

* **Narrowed**, as `Range<0, 300>` to `Range<0, 100>`: the new version refuses values that the old one writes.
* **Widened**, as `Range<0, 100>` to `Range<0, 300>`: the old version refuses values that the new one writes.

Both break the wire, unlike a raised maximum length. The temperature logger widened its gain from `1..=16` to
`100..=1600` hundredths when it started line 2, and the checker names the side that refuses:

```ww
--8<-- "docs/generated/thermo/check_break.txt:11:12"
```

[[Bounds|bounds]] are compared by value: `RangeDec<-5, 25, -1>` and `RangeDec<-50, 250, -2>` are both `-0.5..=2.5`, the same
bound. `Saturating` in the place of a bound accepts the same values as `Unbounded`, so a change between the two is
compatible. `Wrapping` on one side only breaks: a wrapping number is a position modulo its storage, and a reader
would take a wrap for a jump.

## Generic types

A generic struct or enum, such as `Timed<T>` or `Window<const N: usize>`, evolves like any other type. Its fields
follow the rules of its size assumption, and its arguments follow their own. Its parameters are compared by position
and kind:

* Renaming a parameter changes nothing.
* Adding, removing or reordering parameters breaks, also when a default keeps old code compiling: every use on the
  wire carries one argument per parameter.
* Turning a literal length into a parameter, `[u16; 4]` to `[u16; N]`, breaks the definition. Uses that end up with the
  same length, such as `Window<4>`, keep their bytes.
* A use with other arguments, `Window<4>` to `Window<8>`, is another type.

## Sparse structs

A [`sparse` struct](../serdes/sparse.md) has a slot per field, each an
`Option<T>`. New fields can be appended after the last slot, without `#[default]`: older data reads them as `None`,
and older readers ignore them.

A field can't be inserted before the last slot, also not into an unused one. A reader that doesn't know the slot
can't skip a value in it. A field's slot and type stay as they are, while its name may change. Turning an ordinary struct into a sparse one, or back, changes every byte.

## Series

A [`Series`](../serdes/series.md) has bytes of its own, so `Vec<T>` to `Series<T>`, or `Series<u32>` to
`Series<u64>`, breaks. How its columns are encoded is not part of the type: each writer picks an encoding, and every
reader reads all of them. A struct or enum inside a series evolves as it does on its own.

## Characters

A `char` is a type of its own, so a change from or to any other type breaks. That holds for `UNib32` and `u32` too,
although a `char` is the `UNib32` of its code on the wire. A reader of the other type would take a letter for a
number, or refuse a number that is not a Unicode scalar value.

## Sets of enum variants

An `EnumSet<E>` carries one bit per variant of `E`, so the rules are about which bit names which variant. A variant
added after every other one is compatible: an older reader drops its bit, and a newer reader never sees it from an
older writer. Three changes break:

- Removing a variant, because a newer reader would drop what an older writer meant.
- Reordering or renaming variants, because a bit would name another variant.
- Adding a variant between others, in a gap of their discriminants.

A set is a type of its own, so a change between `EnumSet<E>` and `E`, or a number of the same bytes, breaks too. An
enum used only in sets is checked by these rules, not by the rules of an enum: it needs no `#[future_version]`
variant.

## Hashed and signed records

A record that is hashed or signed travels and is stored as the bytes its writer wrote. It is never encoded again to
check it.

A change these rules allow still changes what a value encodes to. Suppose a log keeps the hash of each change, and a
new version appends a field to the change. A newer reader decodes an old change and gives the field its default. When
it encodes that value, the field is in the bytes, so their hash is another one and a sound record looks damaged. An
older reader has the same trouble with a newer record, because it skips the field it doesn't know. The checker can't
warn about this, since both versions read each other's values correctly.

[`ww_api::Verbatim`] holds the bytes of a `T` as written and decodes them when you call `read()`. Writing it puts the
same bytes back. The type below keeps the change that a hash covers:

```rust
--8<-- "crates/model/ww_api/tests/verbatim.rs:verbatim"
```

The derive names the owned type of a field `ChangeBytes<'i>` `ChangeBytesOwned`, so a `T` with a lifetime needs the
pair of aliases. The rules for such a field are:

* On the wire and in a [[snapshot]] the field is a `Change`. Replacing `Change` by `Verbatim<Change>`, or back, changes
  no byte, and the checker compares the fields of `Change` as before.
* Take the hash or the signature over `bytes()`, and store and pass on the `Verbatim` itself. Only the writer of a new
  record calls `encode()`.
* `T` must be an unsized type, because only such a value has a size of its own to cut it out by. Any other type doesn't
  compile.
* `Verbatim` goes into a field of a struct or an enum. As an argument or a property on its own it is an error, because
  generated code there would decode the value and encode it again.

When the hash covers more than one field, put them in one unsized struct and hold that struct as a `Verbatim`.

## Not decided yet

Two changes of a return type are open questions rather than rules. One is `T` to a struct that contains `T`, other
than a transparent wrapper of it. The other is `T` to `Vec<T>`. The checker reports both as breaking for now.

## Where to go next

* [Rules for APIs](rules_api.md) applies these rules to arguments, results and items, and adds the rules for
  [[methods]], [[properties]], [[streams]] and traits.
* [Rules for stored settings](rules_settings.md) covers values that outlive the firmware that wrote them.
* [Units by meaning](units_by_meaning.md) shows how units, scales and [[origins]] compare.
