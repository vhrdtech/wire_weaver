---
level: nomicon
---

# The definition cache

When a device's signature is in no snapshot of the host, the host needs the definition itself. Codegen keeps one
for exactly this case, and the saved [[snapshots]] keep the ones a refresh replaced.

## The cache on the build machine

Codegen also writes every definition it leaves out of a device's [[introspection]] data to
`~/.wire_weaver/definitions/` on the machine it builds on. The file holds the canonical bundle's bytes with docs. Its
name is the crate, version, kind, name and [[shape signature]], for example `ww_si-0_1_0-type-Volt-049a2a94f6d68bb5.ww`.
A build with other docs of the same shape overwrites the file, so the newest docs win.

An older entry, written before the shape signature existed, carries the signature with docs in its name. The lookup
still finds it, because it computes both signatures of the entries of that crate, version, kind and name.

## What a host does with it

A host may not find a skipped definition in its [[snapshots]] under its signature. The host, such as
`wire_weaver_client`, the `ww` command line or Python's `connect()`, then looks it up in the cache with
`ww_self::inline::inline_skipped_or_cached`. The lookup checks the bytes against the reference before it uses them.
It puts the definition back in line, and the API check compares it with the host's own by the
[evolution rules](../evolution/rules.md), with a warning:

```text title="sketch: the warning"
Device API has type ww_si::Volt 0.1.0 with signature 049a2a94f6d68bb5 (this host's is 0af8195a2e0069fe): likely a
build from another revision of an unpublished crate, its definition is from the definition cache and is compared by
the evolution rules
```

A generated client carries its own API, so it warns only when the device names another definition than the client does.
The snapshot on this machine can be from a third build, and then says nothing about the two.

A [[resource]] fails the check only when the host finds no definition with that signature anywhere. The error names
both signatures, the likely cause and the fix. Either rebuild and reflash both sides from one revision, or build the
device's firmware once on the host's machine. Its definitions then get into the cache.

Entries are a few hundred bytes each, and nothing changes them once written. An entry's bytes leave out what its
signature leaves out, an enum's catch-all for example. A `.leftout` file beside the entry [records
it](checker_dependency_changes.md#what-the-bytes-leave-out-evo-111). Deleting the directory loses only the
ability to talk to such devices.

## Superseded definitions in snapshots

The saved [[snapshots]] keep such definitions too. `ww api save` may refresh the snapshot of a version that is not
published. It then keeps each definition of the crate's own whose signature with docs changes, in the same format, in
the crate's `api_snapshots/superseded/`. `ww_snapshots::Resolver::superseded` finds it by either signature, wherever the
snapshot came from.

For a refresh made before this feature existed, `ww api keep-superseded` reads the earlier snapshot from git history
and keeps its definitions. A host looks in the snapshots before the cache (`Resolver::inline_skipped`), so any machine
understands a device built before the refresh. `ww_self::inline::inline_skipped_by_signature` takes any such
lookup. [Inside the checker](checker_dependency_changes.md#superseded-definitions-evo-68) shows how the checker
uses them.
