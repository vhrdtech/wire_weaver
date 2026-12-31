---
level: nomicon
---

# Inside the checker

[The evolution checker](checker_tool.md) gives a verdict. This chapter shows how it gets there, where that isn't obvious. It is for changing the checker, for a `ww_stdlib` crate whose [[snapshots]] other crates depend on, and for making sense of a surprising `note:`.

| Page | What it explains |
|---|---|
| [Fields in padding bits](../nomicon/checker_padding.md) | Which bits a new field may take, with real bytes both ways. |
| [Snapshots and signatures](../nomicon/checker_signatures.md) | How a snapshot names a definition of another crate, and what changes that name. |
| [A dependency that changed](../nomicon/checker_dependency_changes.md) | A crate that changed without a version bump, and the definitions a refresh keeps. |
| [Older snapshots and pins](../nomicon/checker_older_snapshots.md) | Reading a snapshot an older wire_weaver saved, and refreshing a frozen fixture's pins. |

## Where the checks live

The checks live in `wire_weaver_evolution`. They are the same for `ww api check`, for `Check` in an [[API crate]]'s own test and for `wire_weaver_client` at connect time.

| Module | Does |
|---|---|
| `compat::TypeCheck` | Types and markers, including [units by meaning](units_by_meaning.md#in-code). |
| `Rule` | The rule each finding names. |
| `check::last_number` | Enums that run out of numbers (EVO-115), from the source only. |
| `removed_types` | Removed types that only a removed variant used (EVO-120). |
| `layout` | Fields added into padding bits. |
| `superseded` | The kept definitions, with what their bytes leave out (EVO-111). |
| `pins` | `refresh-pins`. |

Its tests are grouped by topic: `tests::in_place` (EVO-67), `tests::superseded` (EVO-68), `tests::by_meaning` (EVO-17), `tests::moved_from`, `tests::moved_type` (EVO-97) and `tests::root_cause` (EVO-21).
