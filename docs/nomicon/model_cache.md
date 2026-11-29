---
level: nomicon
---

# The definition cache

When a device's signature is in no snapshot of the host, the host needs the definition itself. Codegen keeps one
for exactly this case, and the saved snapshots keep the ones that were replaced.

## The cache on the build machine

Every definition that codegen leaves out of a device's introspection data is also written to
`~/.wire_weaver/definitions/` on the machine it builds on. The file is the canonical bundle's bytes with docs, named
after the crate, version, kind, name and shape signature, for example `ww_si-0_1_0-type-Volt-049a2a94f6d68bb5.ww`.
A build with other docs of the same shape overwrites the file, so the newest docs win. An entry written before
the shape signature existed is named by its signature with docs and is still found: the lookup computes both
signatures of the entries of that crate, version, kind and name.

## What a host does with it

A host (`wire_weaver_client`, the `ww` command line, Python's `connect()`) that doesn't find a skipped definition in
its snapshots under its signature looks it up there, with `ww_self::inline::inline_skipped_or_cached`. The lookup
checks the bytes against the reference before it uses them. The definition is put back in line, and the API check
compares it with the host's own by the [evolution rules](../evolution/rules.md), with a warning:

```text title="sketch: the warning"
Device API has type ww_si::Volt 0.1.0 with signature 049a2a94f6d68bb5 (this host's is 0af8195a2e0069fe): likely a
build from another revision of an unpublished crate, its definition is from the definition cache and is compared by
the evolution rules
```

Only when no definition with that signature is found anywhere does a resource that uses it fail the check. The error
names both signatures, the likely cause and the fix: rebuild and reflash both sides from one revision, or build the
device's firmware once on the host's machine so that its definitions get into the cache.

Entries are a few hundred bytes each and are never changed. Deleting the directory loses only the ability to talk to
such devices.

## Superseded definitions in snapshots

The saved snapshots keep such definitions too. When `ww api save` refreshes the snapshot of a version that is not
published, each definition of the crate's own whose signature with docs changes is kept in the same format, in the
crate's `api_snapshots/superseded/`. `ww_snapshots::Resolver::superseded` finds it by either signature, wherever the
snapshot came from.

A refresh that happened before the feature is made up for with `ww api keep-superseded`, which reads the earlier
snapshot from git history. A host looks in the snapshots before the cache (`Resolver::inline_skipped`), so a device
built before the refresh is understood on any machine. `ww_self::inline::inline_skipped_by_signature` takes any such
lookup. [Inside the checker](checker_dependency_changes.md#superseded-definitions-evo-68) shows how the checker
uses them.
