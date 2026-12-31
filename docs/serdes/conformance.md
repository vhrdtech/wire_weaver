---
level: nomicon
---

# Conformance corpus

The [[ShrinkWrap]] [[wire format]] is computed in more than one place, on purpose. `#[derive_shrink_wrap]` lays out
a type from the type's own Rust definition. It can't depend on the [[introspection]] model (`ww_self`), because that
model is itself encoded with the derive.

Everything outside the derive works from the model instead. The [[dynamic client]], Python, the `ww` CLI and the GUI
compute the layout again from introspection data. Generated C (and other languages later) comes from it too. Instead
of a shared intermediate form, one corpus of cases is the contract that keeps them byte for byte the same.

Each case is a type, a value and the bytes that value has on the wire, its [[golden bytes]]. Every consumer has to
encode the value to exactly those bytes and decode them back to the value:

| Consumer | How it runs a case |
|---|---|
| `derive` | The value as the owned Rust type `#[derive_shrink_wrap]` generates, encoded and decoded. The reference: it runs every case. |
| `borrowed` | The borrowed type (`Inner<'i>`, `RefVec`, `&str`: what firmware writes with), found by the case's `type`: the golden bytes read and written again must be the golden bytes, and what it wrote, read with the owned type, the value. Every property of `Conformance` has a borrowed type (the `borrowed` test fails otherwise), so only a type without a borrowed form, or a value that must not encode, carries a gap. |
| `dynamic` | `ww_self::ValueOwned::ser_shrink_wrap_dyn` / `des_shrink_wrap_dyn` with the type from the API model of `tests/conformance_api`, loaded from source as for a device's crate. |
| `explain` | What [`ww explain`](../reference/cli/explain.md) is made of: the value written as a Rust expression (`ww_self::expr::to_expr`) and read back (`parse_value`) before it is encoded; the golden bytes decoded by `ww_self::explain`, whose map of the bits must hold: every bit in exactly one part (a value, a length, a discriminant, a flag, padding, a header, bytes skipped from a newer version). |
| `python` | `wire_weaver_py`'s `load_api(..).<type>.encode` / `.decode`, with the value as Python gives it. |
| `c` | The C runtime (`shrink_wrap_c`) for a single number, bool, string or byte list; the generated C readers of `fixed_layout` and `head_tail` types, compiled with `cc` and run on the golden bytes. Other types wait for C generated from the model (API-26). |

The [conformance matrix](conformance_matrix.md) lists every case and what each consumer does with it.

## Where it lives

- `tests/conformance/corpus.json`: the cases, the only copy. JSON, so every consumer reads it as it is.
- `tests/conformance_api`: the types. Each type of a case is a [[property]] of the `Conformance` trait
  (`property!(rw shape: Shape<'i>)`), which is how the dynamic consumers find it in the API model. Types that
  aren't in the model (a `head_tail` type, `TailBytes`) are defined there but not listed in the trait.
- `tests/conformance`: the runner. `src/derive.rs` has the derive's value of every case, and `src/borrowed.rs` the
  [[borrowed]] type of every case type. `src/json.rs` turns a corpus value into a `ValueOwned`, `src/c.rs` writes
  and runs the C, and `src/explain.rs` checks the bit map. `tests/matrix.rs` has one test per consumer and four more:
    - `corpus`: the file is well formed and `derive.rs` has every case.
    - `report`: the matrix page is up to date.
    - `frozen_bytes`: [frozen golden bytes](#frozen-golden-bytes) (TEST-24, `src/frozen.rs`).
    - `coverage`: the [coverage guard](#coverage-guard) (TEST-25, `src/coverage.rs`).
- `tests/conformance_py`: the Python consumer, the same rules: `wire_weaver_py` of this checkout built as the
  `wire_weaver` module by maturin, and `tests/test_conformance.py` run by pytest (`just test-conformance-py`).

`just test` runs all six. A failure names the case, the consumer and what differs, the first differing byte for
an encode:

```text
case 'fixed.numbers', consumer c: (the part that runs) decode: C check failed: t_fixed_numbers_a(p) == 18u
case 'fixed.numbers', consumer dynamic: encode: bytes differ at byte 0: got 125634debc9a7808... (46 bytes), golden 135634debc9a7808... (46 bytes)
```

## A case

```json
{
  "name": "struct.flags.relocated",
  "type": "flagged",
  "value": {"a": 5, "early": "hi", "res": {"Ok": 7}, "tagged": {"Pair": {"first": 1, "second": null}}, "late": 300},
  "bytes": "bc686907a0012c0122",
  "gaps": {"c": "no generated C for this type yet: C from the ww_self model (API-26)"}
}
```

- `name`: unique, `area.what`.
- `type`: the [[property]] of `Conformance` with the case's type, or the Rust type name of one outside the model.
- `value`: the value in the form Python uses (`crates/tools/wire_weaver_py/src/convert.rs`), listed in the table below. Every
  field is given.
- `bytes`: the [[golden bytes]] in hex, spaces allowed.
- `direction` (default `both`):
    - `decode`: the bytes decode to the value, but the value encodes to something else. Old data read by a newer
      type and a newer variant read by an older one are such cases.
    - `reject`: the bytes must not decode (`value` is `null`).
    - `reject_value`: the value must not encode (no `bytes`).
- `bytes_from`: the bytes are another case's (old data for an evolved type), copied when they are filled in.
- `gaps`: a map from consumer to why it can't run the case yet. Each reason ends with the `FEATURES.md` id that
  fixes it, or says *by design*, or *reader only* for a C reader without a writer. A consumer that can't run an
  unmarked case fails the test, and so does one that passes a marked case. A gap is never skipped silently, and a
  fixed one is noticed.
- `note`: what the case checks, when the name doesn't say it all.
- `wire_change` (default none): `"EVO-n / reason"`, the escape the [frozen golden bytes guard](#frozen-golden-bytes)
  accepts for a deliberate change to this case's `bytes`, `direction` or `bytes_from`.

| Value | Form in `value` |
|---|---|
| number, `bool`, string | the number, `true` / `false`, the string |
| number beyond 64 bits | a string, because JSON parsers lose it |
| list, array, tuple, range, bytes | a list |
| struct | an object of fields |
| tuple struct | a list of fields (the value itself for one field) |
| unit struct, `None` | `null` |
| enum | `"Variant"` or `{"Variant": fields}` |
| `Result` | `{"Ok": ..}` or `{"Err": ..}` |
| variant of a newer version | `"<unknown N>"` |

## A codec case

A case of a codec's `Coded` type (LVL-6, STD-109) also says what its code means. `decoded` is the stored number of
the `Fixed` the code decodes to. `encodes_to` is the code that number encodes back to (nearest-even), where it isn't
the case's own.

The derive checks both fields with the typed `Codec`. The [[dynamic client]] checks them with the codec's definition
in the model (`ww_self::units::codec_decode` / `codec_encode`), and Python by the `ww.Quantity` it reads. Both fields
are sealed like the [[golden bytes]]: a change to a codec that moves what a code means fails here.

```json
{
  "name": "stdlib.si.coded.mu_law.negative_zero",
  "type": "coded_mu_law",
  "value": {"raw": 127},
  "bytes": "7f",
  "decoded": 0,
  "encodes_to": 255
}
```

## A requantize case

The `requantize` list holds conversions instead of bytes (STD-63, [Rounding and overflow](../std_library/rounding.md)).
Each one converts a stored number of one scale and storage to another, with a named rounding and overflow policy.
Every consumer has to give the result bit for bit.

```json
{
  "name": "requantize.bam16_to_bam8.full_turn.wrap",
  "conversion": "BAM16 -> BAM8",
  "factor": {"pow10": 0, "rest": {"pow2": -16, "irrational": null, "factors": [null, null, null, null, null, null, null, null, null, null, null, null]}},
  "to": "u8",
  "value": 65408,
  "rounding": "nearest_even",
  "overflow": "wrap",
  "result": 0
}
```

- `conversion`: the typed conversion the derive runs, by its id in `tests/conformance/src/requantize.rs`
  (`Fixed::requantize::<P2, T2>`); the derive also checks that `factor` is the quotient of its scales.
- `factor`: the quotient of the scales, a `magnitude` value. A [[dynamic client]] has only this factor: it reads it
  through the model and runs `exact_units::Requantizer` with the target storage `to`.
- `rounding` (`truncate`, `floor`, `ceil`, `nearest_even`, `nearest_away`), `overflow` (`checked`, `saturate`,
  `wrap`) and `result`, `null` for no value.
- `gaps`, `note` and `wire_change` as for a case: a `result` is as frozen as [[golden bytes]].

Results are worked out independently of the Rust code (exact fractions, and 60 digits of π for scales with π).
Python runs every case through `ww.requantize` (the factor as the model gives it, its bytes). C runs them through
`sw_requantize()` (`crates/device/shrink_wrap_c/sw_requantize.h`). `tests/conformance/src/c.rs` works out each factor's constants
on the host from the same `Magnitude`, as a code generator would. It emits them into one C program for all cases,
then compiles and runs it.

## A signature case

The `signatures` list seals the two signatures of a definition (EVO-69, [`ww_self`](../nomicon/model_signatures.md)):
the [[shape signature]], without docs, and the signature with docs. A device leaves a definition its host already
knows out of its [[introspection]] data and names it by these signatures. [[snapshot|Snapshots]] name their
dependencies the same way, so the signatures are as much a part of the wire as [[golden bytes]]. Only
`ww_self::signature` calculates them, and every consumer goes through it.

```json
{"name": "signature.struct.docs", "definition": "type Signed", "shape": "7f0a980582914d0b", "with_docs": "9dbe71ee06aa30b1"}
```

- `definition`: `type Name` or `trait Name` in the API model of `tests/conformance_api`, loaded from source. The
  types of these cases are defined there for this alone: their names, fields and doc comments never change.
- `shape`, `with_docs`: hex. A new case has `"?"`; the `signatures` test prints both values to fill in.
- `note` and `wire_change` as for a case.

Besides the sealed values, each case checks how the two signatures relate. The definition with its docs cleared has
the same shape signature, and its signature with docs then equals that shape signature. A reference is the shape
signature followed by the signature with docs. An 8-byte reference matches by either.

## Shape cases

Writers have disagreed most about where a list or a string sits. It may be empty or not, start on a byte or
mid-byte, and come last in its struct or be followed by a bit. In one such bug (SW-81), the [[borrowed]] derive
padded an empty byte list that started mid-byte. So every list-like and string-like field kind has generated shape
cases, named `shape.<kind>.<layout>.<count>`:

| | |
|---|---|
| kinds | `bytes` (`RefVec<u8>`), `vec` (`RefVec<u16>`), `vec_bool`, `vec_str`, `str`, `option` (`Option<RefVec<u8>>`), `array` (`[u8; N]`), `tail` (`TailBytes`, last only) |
| layouts | `aligned_last`, `aligned_bool` (followed by a `bool`), `mid_last` (after a `bool`), `mid_bool` |
| counts | `empty`, `one`, `many` (for `option`: `None`, `Some` of an empty list, `Some` of three bytes) |

They run through every consumer like any case. The `borrowed` consumer also builds each value from slices, as
firmware does. It checks that this value writes the [[golden bytes]], and that they read back as the value.

One table, `tests/conformance/src/shapes.rs`, gives three things: the types and [[property|properties]] in
`tests/conformance_api` (between the `shape` markers), the Rust values (`src/shape_values.rs`) and the corpus cases.
The `shapes` test fails when one of them is not what the table gives, and `just conformance-update` writes them. A
new kind is a line in that table.

## Frozen golden bytes

Once a case's `bytes` are in, they are the contract. Nothing may change them, remove the case, or change its
`direction` or `bytes_from` unnoticed. `CONFORMANCE=update` on its own only refuses to *overwrite* bytes already
filled in (`corpus::fill_in_bytes` skips a case unless `to_fill()`). A plain text edit, or a reset of `bytes` to
`"?"` followed by another update, would re-seal them silently.

The `frozen_bytes` test (`tests/matrix.rs`, `conformance::frozen`, TEST-24) catches such edits. It reads the corpus
at a baseline commit with `git show <sha>:tests/conformance/corpus.json` and compares every case found there with the
corpus on disk. A case whose `bytes`, `direction` or `bytes_from` changed, or that disappeared, fails the test by
name with its old and new values. So a session branch that touches sealed bytes fails `just test` and the landing
gate, which runs on the branch rebased onto main. The guard seals a requantize case's `result` and a signature
case's `shape` and `with_docs` the same way.

### Which commit is the baseline

The baseline is `CONFORMANCE_BASE=<sha>` when it names a real commit. Otherwise it is `git merge-base HEAD
origin/master`, falling back to the local `master`. This default suits a pull request or a local run, where
`origin/master` still differs from `HEAD`. It fails on CI after a push to master: `origin/master` is then already
`HEAD`, so the guard would compare the corpus with itself.

So CI's `test` and `coverage` jobs set `CONFORMANCE_BASE` to the commit before the pushed range
(`github.event.before`) on a push. Otherwise they leave it empty, which falls through to the default lookup.
A branch's first push has no prior commit, and `github.event.before` is then all zeros. The guard treats that as
nothing to compare against, the same as a missing merge base.

### How an older corpus is read

The guard reads the baseline corpus with its own minimal, forward-compatible schema, `frozen::LenientCase`. It
takes `name`, `bytes`, `direction`, `bytes_from` and `wire_change` and ignores everything else. The current `Case`
struct would fail on a field added, renamed or made required since the baseline commit. That failure would turn the
guard off silently while the corpus changes shape, just when a bytes change could hide in the same
commit. A baseline that fails even the lenient parse (not JSON at all, or no `cases` array) is not a corpus, so the
test fails loudly.

### When the guard can't run

The guard depends only on the repository's own git history, never on the network. When it cannot run the check, it
prints why and passes:

- without git;
- without a baseline commit to resolve: a shallow clone with only the branch under test, or a `CONFORMANCE_BASE`
  that doesn't resolve;
- without the corpus at that commit, as when TEST-24 itself or the whole corpus first lands.

CI's `test` and `coverage` jobs fetch the full history (`fetch-depth: 0`), so the check runs there. A shallower
checkout elsewhere only loses the check, not correctness.

### Changing sealed bytes on purpose

A deliberate wire break marks the changed case with `"wire_change": "EVO-n / reason"`. The guard accepts the change
only when the mark is new or its text changed since the baseline. A case whose mark matches the baseline's is sealed
again at its current bytes. Otherwise one mark would exempt the case forever instead of for one change. A second
deliberate change therefore needs its own mark: a fresh `EVO-n`, or at least different wording.

The mark alone is an acknowledgment, not a justification. It comes with the matching `EVO-n` item in `FEATURES.md`
and a `### Breaking` entry in the affected crate's `CHANGELOG.md`, saying what changed and why. The matrix report
also lists the mark in its "Wire changes" section, which `just conformance-update` writes.

Once the branch with the change lands on main, the next guard run treats the new bytes as sealed again. Remove the
mark then. Leaving it is harmless, but never reuse it for a later, unrelated change.

### Withdrawing a case

A case can't simply be deleted either. When a wire feature goes, its case moves to the corpus's top-level `withdrawn`
list as `{"name": ..., "reason": "ID / reason"}`. The reason names the `FEATURES.md` item that went, which moves to
*Dropped and superseded*. The guard then lets the sealed case disappear, but the name stays taken: a case of that name
fails while it is withdrawn.

The removal of a feature that reached a release is a wire break. Its entry has `"released": true`, and the guard accepts
only a reason that names the `EVO-n` item of the break. Devices and hosts with that feature are still out there, so the
numbers it used stay reserved. Where such a peer can still send the old bytes, a `decode` case under a new name keeps
them and says what they read as now: `client_server.request.hold_of_an_older_host` reads as an unknown kind.

## Coverage guard

A corpus can also go stale the other way. A wire feature may land without any case exercising it, or someone may
delete the only case that covered a feature. The `coverage` test (`tests/matrix.rs`, `conformance::coverage`,
TEST-25) checks that the cases together cover three things:

- Every variant of `ww_self::Type` must be reachable from some case's type. A `Type` is what a case's type resolves
  to in the API model (`Bool`, `Struct`, `Option`, ...). The walk goes through
  `Vec`/`Array`/`Option`/`Result`/`Box`/`MaxLen`/`Series`/`Tuple` and follows `OutOfLine`/`Instance` into the
  bundle's own `types` array, visiting self-referential types once. It is an exhaustive match, so a new `Type`
  variant fails to compile there instead of going silently uncovered.
- Every wire-relevant `shrink_wrap_derive` directive must be used by some type in `tests/conformance_api`. These
  directives are `final_structure`, `self_describing`, `sized`, `fixed_layout`, `head_tail`, `sparse`,
  `validate = ..`, `ww_repr = ..`, `series`, `#[series(opaque)]`, `no_future_version`, `#[flag]` and
  `#[default = ..]`. The check leaves out directives that don't change serialized bytes (which Rust type is
  generated, derives, doc/display, naming) rather than tracking them.
- Every list-like or string-like field kind of some case's type must have all of its
  [shape cases](#shape-cases), or a gap in `FIELD_KIND_GAPS`. The field kinds are `ww_self::Type` classified by
  `field_kind`, an exhaustive match, plus `TailBytes`.

A kind that no case exercises and no list names fails the test by name. A listed kind (`TYPE_GAPS` /
`DIRECTIVE_GAPS` in `conformance::coverage`) needs a reason ending in a `FEATURES.md` id, under the same rules as a
case's own `gaps`. A listed kind that a new case now exercises also fails, so the mark goes once it no longer
applies. To close a gap, add the missing case (`just conformance-update`, checked against
[the wire format](wire_format.md)). If a case isn't possible yet, list the kind with its reason instead.

## Adding a case

1. If the type is new, add it to `tests/conformance_api/src/lib.rs` and a [[property]] of that type to `Conformance`.
2. Add the case to `corpus.json` with `"bytes": "?"`, and its value as the Rust type to the table in
   `tests/conformance/src/derive.rs`, under the same name.
3. `just conformance-update`: fills in the [[golden bytes]] from the derive and writes the matrix page. Check the bytes
   against what the format docs ([wire format](wire_format.md)) say: once in, they are the contract.
4. `just test`. A consumer that fails gets fixed, or, when the fix is bigger, the case gets a gap mark naming a new
   `FEATURES.md` item for it.

A new wire feature lands with its cases, green across the consumers. A consumer that can't express it yet has a gap
mark and an item, as above. Golden bytes don't change once in: a case whose bytes change is a [[wire format]] change
(see [evolution rules](../evolution/rules.md)).
