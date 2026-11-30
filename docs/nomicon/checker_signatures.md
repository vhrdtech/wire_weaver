---
level: nomicon
---

# Snapshots and signatures

A [[snapshot]] (`api_snapshots/<crate>_<major>_<minor>_<patch>.ron`) holds the crate's own traits and types in full. A trait or type of another crate that the API uses (a `ww_stdlib` trait, a `ww_si` unit) is not copied in. The snapshot names it by its crate, the crate's version and a signature, and leaves the definition out.

A device's [[introspection]] data does the same, so a device doesn't spend flash on definitions every host already knows.

## Finding a definition again

The definitions are found again by signature, in these places in order of the host's lookup:

1. the `api_snapshots/` of the crates the checker walked,
2. the [[snapshots]] `ww` embeds and the other sources of a host ([finding snapshots](../evolution/snapshots.md)),
3. the [definition cache](model_cache.md) of a host.

That makes the signature the identity of a definition, and three things follow from it:

- A definition can change without its crate version changing: [a dependency that changed](checker_dependency_changes.md).
- The snapshot that defined it is refreshed and the old definition would be gone: [superseded definitions](checker_dependency_changes.md#superseded-definitions-evo-68).
- A snapshot saved by an older wire_weaver has signatures made over other bytes: [older snapshots](checker_older_snapshots.md).

## Doc comments of a dependency (EVO-69)

A definition has two signatures (`ww_self::signature::Signatures`, [signatures](model_signatures.md)):

| Signature | Over | Tells |
|---|---|---|
| [[shape signature]] | the definition without its docs | its identity: the same when its names, fields and wire shape are, whatever its docs say |
| with docs | the same, with docs | whether the text changed too |

A reference to another crate's definition (a `Skipped*` item in the model) is its [[shape signature]] followed by its signature with docs, 16 bytes. In [[introspection]] data without docs, it is the shape alone, 8 bytes. A reference saved before EVO-69 is a signature with docs alone, 8 bytes, and is matched as such (`Signatures::matches`).

## Everything goes by shape

- Devices leave a known definition out when the shape matches (`skip_known`), and hosts put it back by shape and list other docs (`Inlined::docs_differ`).
- A device rebuilt with other docs and the same API connects as the same API, and the [[client]] logs "documentation updated" (`DeviceApiInfo::docs_updated_since`).
- The definition cache is keyed by shape.
- The checker compares references by shape only. When only the docs differ, the report gets a note (`Report::notes`) and the verdict doesn't change:

```text
note: type exact_units::IndexFrom1 0.1.0: doc comments changed since the old version was saved, the definition is the same
```

An API's own doc comments are different: they are part of its [[snapshot]], and a change needs the compatible bump ([doc comments](../evolution/versions.md#doc-comments)).

## A snapshot from before EVO-69

It holds the signature with docs alone. The checker finds the definition it names among the ones it knows and reads its shape from it. It looks in the [[snapshot]] of that crate version, in the source and among the [superseded](checker_dependency_changes.md#superseded-definitions-evo-68) ones. The checker never edits an old snapshot: it reads it as it was saved.

The skipped references in [[introspection]] data and the API hashes changed once with EVO-69. The `signatures` cases of the [conformance corpus](../serdes/conformance.md) hold the bytes.
