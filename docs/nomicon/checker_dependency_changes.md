---
level: nomicon
---

# A dependency that changed

A [[snapshot]] names another crate's definitions by signature. This page is about what the checker does when that crate changes under the name, and what a refresh keeps so old names still resolve.

## Changed without a version bump (EVO-67)

A crate version that is not published yet can change without a bump. `ww_error` 0.1.0's `CommonError` gained a typed index this way. The [[snapshot]] of a crate that uses it then names one signature while the source names another.

The checker looks both definitions up: the snapshot's in the snapshots built into it, the source's in what the walk of the source saw (`wire_weaver_core::SourceNotes::definitions`). When it finds both, it compares them as any two versions of a type. So `arg: u8` to `arg: Index<Argument, u8>` is `u8 -> Index<Argument, u8, Unbounded>, same bytes` in every crate that embeds the type, and a change of the bytes is a break named at the field. This holds for generic types (`exact_units::IndexFrom1`) as for plain ones.

The checker still reports a definition it finds nowhere, by its two signatures. That is a snapshot saved against a revision of the dependency that no snapshot holds any more. Either way the snapshot of the checking crate's current version differs from its source. Save it again while the version is not published (`just save-snapshots` in its repository).

## Superseded definitions (EVO-68)

Saving the dependency again refreshes its snapshot in place, and the definition the other [[snapshots]] name by the old signature would then be gone. A [[superseded definition]] is one such definition, kept. Two things still name it: an API line frozen in a snapshot of its own (`thermo_api`'s retired `wire_v1::Thermo`) and a device built before.

So `ww api save` keeps each definition of the crate's own whose signature with docs a refresh in place changes. It writes them to `api_snapshots/superseded/`, one file per definition. It keeps a docs-only change too: a snapshot saved before EVO-69 names the definition by its signature with docs.

```text
ww_error/api_snapshots/superseded/ww_error_0_1_0-type-CommonError-bb2c2d7eb9d06d70.ww  (in ww_base)
ww_indication/api_snapshots/superseded/ww_indication_0_1_0-trait-Indication-e1b197f7361f73a6.ww  (in ww_stdlib)
```

- It also keeps a trait or type whose own source didn't change, when its signature did: `Indication`'s [[method]] returns a `CommonError`.
- A file holds the same bytes the [definition cache](model_cache.md) keeps for a device's definitions: the definition and everything it refers to, in-line. Its signature is the hash of them, so a file edited by hand fails to load.
- Files stay in the crate's `api_snapshots/superseded/`, next to its snapshots, and travel with them: `ww` embeds them, the cache keeps them, a fetch takes them.
- Commit the files with the refreshed snapshots.

### Who reads them

The checker finds a definition by its signature there (`ww_snapshots::Resolver::superseded`) when the [[snapshot]] of its crate version has another one. The checker then compares a trait changed in place [[resource]] by resource, and a type field by field, as above. A [[client]] putting a device's definitions back finds them the same way.

A definition in a snapshot that was not refreshed keeps the signature it was saved with. When the checker hashes it, each definition of another crate it refers to is the one its signature names: the superseded one where that crate's snapshot was refreshed since, not the current one of the same name. `ww_logic_analyzer` 0.2.0's `RateLimit` holds a `ww_si::Quantity` that `ww_si`'s refresh replaced, and still hashes to the signature `ww_signal_generator`'s snapshot names (`ww_self::signature::type_signatures_by_reference`).

A refresh needs the old definitions of the other crates that a definition refers to. It finds them in the walked crates' snapshots, in what an earlier refresh kept, or in the snapshots `ww` embeds. Otherwise `ww api save` warns that the definition can't be kept.

### A refresh that happened before

Git history makes up for a refresh from before these files existed. Take the earlier [[snapshot]] and keep what the current one no longer has:

```console
$ git show <earlier-commit>:ww_indication/api_snapshots/ww_indication_0_1_0.ron > old.ron
$ ww api keep-superseded old.ron --current ww_indication/api_snapshots/ww_indication_0_1_0.ron \
    --into ww_indication/api_snapshots/superseded
```

The earlier snapshot must parse with today's model, and the tool needs the definitions of other crates it refers to, as `ww api save` does.
