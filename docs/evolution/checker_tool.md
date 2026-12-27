---
level: advanced
---

# The checker

Remembering every rule of [Rules for data types](rules.md) and [Rules for APIs](rules_api.md) is not a job for people.
The [[evolution checker]] does it. It compares an [[API crate]] with the [[snapshot]] of its last release. It says what
changed and whether that is compatible, and it names the wire and [[crate versions]] the change needs. It reads the crate
from source, so nothing has to be built.

The checker runs in three ways, all with the same rules:

* `ww api check` on the command line, which this chapter uses;
* a test in the API crate, so that `cargo test`, CI and a pre-commit hook check every commit, as
  [Checking every commit](checking_every_commit.md) sets up;
* the `wire_weaver_evolution` library, from other tools.

## A first check

`ww api check` takes a crate's directory or a [[snapshot]] file. Given a crate, it compares the source with the newest
snapshot in the crate's `api_snapshots/` whose version is not newer than the one in `Cargo.toml`. Given a snapshot
file, it compares that snapshot with the previous one of the same API in the same directory.

The temperature logger's [[crate version]] 2.1.0 added `calibrate` to line 1. Its snapshot, checked against the one
before it, reads:

```ww
--8<-- "docs/generated/thermo/check_revision.txt"
```

The first line names both sides and the kind of change: compatible changes here. The `needs:` line gives the two
bumps the change needs, a new wire revision and the crate's compatible position. Each change follows on a line of its
own, and the last line is the verdict: both versions were bumped enough.

`--against` compares with a snapshot of your choice instead of the newest one. Without any snapshot to compare with,
the check passes and says so, unless `--strict` is given: then it fails and names the `ww api save` to run.

## Reading a breaking report

A breaking change is listed with the rule it breaks and the page where that rule is explained. When line 1 of the
temperature logger gave way to line 2, the checker found seven breaks:

```ww
--8<-- "docs/generated/thermo/check_break.txt"
```

Every `breaking:` line names the item, then the path into its type down to what changed. Here it is the scale of
`Sample::temp`, from hundredths to thousandths of a kelvin. A `breaking (Rust only, the wire is compatible):` line is
a break of Rust code alone, such as the removed variant `Mode::Triggered`. It needs a breaking crate bump but no new
line.

The `warning:` lines name additions without `#[since]`, and the `proposal:` lines, when there are any, name
[[resources]] of the same name at another place. Across a line break, the last line before the verdict says
that resources were matched by path and `#[moved_from]`, as
[Rules for APIs](rules_api.md#moving-a-resource-across-a-line-break) explains.

## When the check fails

A check fails when the [[crate version]] or the [[wire version]] is not bumped enough. Its error names the version to put
into `Cargo.toml` and the page that explains the bump. For a [[snapshot]] that exists already, it adds that the version
is released and never changes, so the change needs a new version.

The checker checks the two versions apart. A trailing argument with a default, for example, needs only a new wire
revision. Yet it needs a breaking crate bump, because the [[handler]] and the [[client]] call get other parameters.

When both are short, the error names both: first the crate version to set, then the wire version to set in
`[package.metadata.wire_weaver] wire`. A wire version that goes back, or that is no longer declared, fails as well.
So does a `#[since]` newer than the crate's own wire version.

A bigger bump than needed always passes. So you can start a new line by hand for a change of meaning that the checker
can't see.

## Several breaks, one cause

A dependency, such as a [[standard library]] crate, can break several items of your crate at once. Every item that
reaches the one type it changed breaks with it. The checker then groups those items under the change that broke
them, with a header such as `6 broken because type ww_board_info::Rework changed:`. Each grouped item keeps its own
rule and counts toward the same bump as it would alone.

A group forms only when a cause reaches two or more items. The cause must also be a dependency's own trait or type,
such as a unit. A field type changed in your own crate names its items one by one.

## Notes

Some lines of a report are `note:` lines, which never change the verdict. One says that a dependency's doc comments
changed while its definition stayed the same. Others say what a [[snapshot]] saved by an older WireWeaver doesn't
record, which the checker then leaves out on both sides. [Inside the checker](../nomicon/checker_signatures.md) explains
how it tells these cases apart.

## Listing every change

`ww api diff` compares the same two versions as `ww api check` and takes the same arguments. Instead of rules and
verdicts, it lists every difference, doc comments included, and it never fails. Line 1's revision w1.2 added one
[[property]]:

```ww
--8<-- "docs/generated/thermo/diff_revision.txt"
```

Each line is an added (`+`), removed (`-`) or changed (`~`) trait, [[resource]], type, field, variant or dependency
version. A changed doc comment is shown as a line diff. Use the diff to review a release, and the check to decide
its versions.

## What is checked

The checker sorts every change into one of four kinds, and each kind needs a bump of its own:

| Change            | Examples                                                                       | Crate bump          |
|-------------------|--------------------------------------------------------------------------------|---------------------|
| None              | the same traits and types, doc comments included                               | none                |
| Doc comments only | a doc comment of a trait, resource, type, field or variant changed             | compatible position |
| Compatible        | a new resource at the end, a field appended with a default, a raised max length | compatible position |
| Breaking          | a removal, a type that one side can't read, a narrowed bound, a rename         | breaking position   |

The checker matches traits and types by name. It matches [[resources]] by their position in their trait while
both versions are on one [[wire line]]. Across a line break, it matches them by their path. It matches enum variants by
[[discriminant]], fields by position.

The checker also compares a resource the way a [[client]] compares its API with a device's when it connects. It compares
the kind, the arguments, the return type, the [[property]] access and the [[stream]] direction. The client and the
checker share that code, so what the checker accepts, a client accepts too.

## Unit-suffix hints

A number whose unit lives only in its name is a change of meaning waiting to happen. Nothing stops the next version
from sending milliseconds in `timeout_us`. So the checker adds a note for a plain integer whose name ends in a unit
suffix, such as `_us`, `_ms`, `_hz` or `_bytes`. The note names the [[Fixed]] type the number could become, such as
`Fixed<Second, Micro, u64>` for `shared_us: u64`. It never affects the verdict, and it appears even when there is no
[[snapshot]] yet.

A number that really is plain silences the note with `#[no_unit_hint]` on its field or [[resource]]. On a [[method]],
the bare attribute silences every argument, and `#[no_unit_hint(poll_hz)]` only the ones it names. The reasoned forms
are `#[no_unit_hint = "reason"]` and `#[no_unit_hint(poll_hz = "reason")]`. Under `--strict`, a bare attribute fails the
check: writing the reason is a second look at whether a unit fits after all.

## Enums that run out of numbers

The checker warns when a new variant takes the last number of an enum with a fixed-width `ww_repr`, and adds a note when
few numbers are left. Neither affects the verdict. [The last number of an enum](rules.md#the-last-number-of-an-enum)
shows how to keep such an enum open, and how `#[full_enum("reason")]` silences both.

## Limitations

* The checker sees only what is saved. Keep a [[snapshot]] of every released version in `api_snapshots/`.
* It can't know whether a version was released. A hook or a review keeps released snapshots unchanged, as
  [Checking every commit](checking_every_commit.md#a-released-snapshot-never-changes) shows.
* A change of meaning that keeps the bytes and the types, such as a value that now counts something else, can't be
  detected. A change of unit, scale, [[origin]] or bound is detected, as [Units by meaning](units_by_meaning.md) shows.
* A new field fills [[padding]] bits only when that works for every bit offset the type can start at.

## Where to go next

* [Checking every commit](checking_every_commit.md) runs the checker from the [[API crate]]'s own test.
* [Snapshots](snapshots.md) explains what a [[snapshot]] holds and where the checker finds one.
