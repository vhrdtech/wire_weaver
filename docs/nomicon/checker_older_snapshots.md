---
level: nomicon
---

# Older snapshots and pins

A [[snapshot]] lives as long as the version it describes. The checker reads one that an older wire_weaver saved, and a frozen fixture can follow the live library without being saved again.

## A snapshot saved by an older wire_weaver (EVO-70)

A newer wire_weaver may record more about an API than the one that saved a [[snapshot]]. A field of the API model that a snapshot file has nowhere was not recorded by its writer. The checker compares both sides without it, and says so (`not compared: ItemEnum::future_version, ...`, see [the current version's snapshot](../evolution/checking_every_commit.md#the-current-versions-snapshot)).

Signatures are the harder case. A snapshot saved before a field of the model that signatures include (`ApiBundle::wire`, EVO-24) holds signatures made over other bytes. So the checker doesn't require the two sides' signatures to be equal.

It still compares a definition whose signature changed when it knows both definitions. A signature that names a known definition was made over the same bytes. Such a definition is in the snapshot of its crate version, in the source or among the superseded ones. A dependency changed in place is then a compatible change or a break named at the field, as in a snapshot of today's format. Only a signature that names nothing known is let through unchecked.

## Frozen fixtures and `ww api refresh-pins`

A frozen [[snapshot]] can stand for a released API and still follow the live [[standard library]] on purpose. The `nucleo_g0b1re_api` fixture in the ww_stdlib repository does. Its pins stay in line with the source without the fixture being saved again, since saving would rewrite it in today's format:

```console
$ ww api refresh-pins tests/nucleo_g0b1re_fixture
```

- It rewrites only the signatures by which the snapshot of the crate's current version names other crates' traits and types, and those crates' versions. An 8-byte reference stays 8 bytes.
- It refuses when the source no longer works with the snapshot on the wire, printing the report, unless `--accept-breaking` (a stated break of the dependency). `--dry-run` prints what would change.
- No signature bytes are edited by hand. The fixture's tests require a wire-compatible verdict against the live standard library (not "no changes"), and the older-format checks run on a copy with refreshed pins.

The fixture and its tests (`old_format_snapshot_passes_against_unchanged_source`, `compatible_stdlib_change_passes_the_fixture`, `breaking_stdlib_change_fails_the_fixture`) live in the ww_stdlib repository. Here `tests/stdlib_evolution`'s `signatures_from_before_marker_definitions` reads the `ww_timebase::Clock` pin from a byte-identical copy of the fixture's snapshot (`tests/stdlib_evolution/pins/`).
