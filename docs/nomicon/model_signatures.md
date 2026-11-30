---
level: nomicon
---

# Signatures

A device may leave a definition out of its [[introspection]] data when the host can be expected to have it. The host
must still know it is the same definition. A signature is what tells it.

## Two signatures

`ww_self::signature` computes two signatures for a trait or a type. Each is a SHA-256 truncated to 8 bytes,
`SIGNATURE_LEN`, of a canonical bundle. That bundle holds just the definition and everything it refers to, in line,
with indices renumbered in the order of first use. Neither depends on where the definition sat in the original bundle
or what was beside it.

- The **[[shape signature]]** leaves every doc comment out. It is the definition's identity: its names, fields and wire
  shape. Devices, hosts, snapshots and the [[evolution checker]] match definitions by it, so fixing a doc comment changes
  no identity.
- The **signature with docs** covers the same bundle with its docs. Under one shape, it differs exactly when some doc
  comment differs.

`trait_signatures` and `type_signatures` return both, as `Signatures { shape, with_docs }`. They take a `Resolve`
callback to look up skipped definitions on the way, for example from a crate's published [[snapshot]].

## What a skipped definition stores

A skipped location stores a reference, `Signatures::reference`: the [[shape signature]] followed by the signature with
docs, 16 bytes, in [[snapshots]] and in [[introspection]] data with docs. In introspection data without docs it is the shape
signature alone, 8 bytes, since `drop_docs` removes the docs.

`Signatures::matches` says how a reference relates to a definition:

| Result | Means |
|---|---|
| `Exact` | The same shape and the same docs. |
| `DocsDiffer` | The same shape, other docs. |
| `Shape` | An 8-byte shape signature matched; there are no docs to compare. |
| `No` | Not this definition. |

An 8-byte reference that equals the signature with docs is `Exact`: it was saved before the shape signature existed.
The [[conformance corpus]] seals the signatures of a few definitions, as [a signature case](../serdes/conformance.md#a-signature-case)
shows.

## Putting definitions back

`ww_self::inline::inline_skipped` resolves each skipped location and checks that the definition it found has the
shape the reference names. It then replaces the location in place and appends whatever the restored definition
refers to. Anything not found, or found with another shape, comes back as a `NotInlined` with its kind, crate, name
and the reason. The function never substitutes it silently.

A definition found with the same shape and other docs is put back and listed in `Inlined::docs_differ`. A [[client]]
may say that the device's documentation differs from the host's. It is never an error.

## When a signature has no match

A [[shape signature]] describes the definition a device was built with. A crate version that is not published yet
changes under the same version number, and so does a signature when the `ww_self` model gains a field. A device
built from another revision than the host then sends a signature the host's [[snapshot]] doesn't have. The next page
shows how that case is handled: [the definition cache](model_cache.md).
