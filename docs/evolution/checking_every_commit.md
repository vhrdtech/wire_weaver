---
level: advanced
---

# Checking every commit

[The checker](checker_tool.md) ran `ww api check` by hand. A check that someone has to remember gets forgotten, so an
[[API crate]] runs the same checker from a test of its own. Then `cargo test`, CI and a pre-commit hook check every
commit the same way. The test uses the checker version that the crate's lock file pins, so nothing has to be
installed.

## The evolution test

The checker is the library `wire_weaver_evolution`. It parses the crate from source, the same as `ww api check`, and
needs neither a [[client]] nor a device. Add it to the [[API crate]] as a dev-dependency:

```toml
[dev-dependencies]
wire_weaver_evolution = "0.6"
```

Then add `tests/evolution.rs`. Blinky's API crate has this test in [`examples/blinky_api/tests/evolution.rs`]:

```rust
--8<-- "examples/blinky_api/tests/evolution.rs:test"
```

`Check::new` takes the crate's directory. `assert` runs the check and fails the test with the same text that
`ww api check` prints. `ww api check` warns when a crate has no such test, since nothing else would catch a wire
break during `cargo test`.

## The current version's snapshot

`require_current(true)` makes the test fail until the version in `Cargo.toml` has its own [[snapshot]] in
`api_snapshots/`, and whenever the source differs from that snapshot. The snapshot is then compared with the previous
version's, so the bump is checked too. This way no version can ship without its snapshot, and every later check knows
what each released version was.

The same test saves the snapshot when `WW_API_SAVE=1` is set:

```console
$ WW_API_SAVE=1 cargo test -p blinky_api --test evolution
```

It writes the current version's snapshot, or refreshes it when the source changed. It refuses, failing the test,
when the version is not bumped enough since the previous snapshot. `ww api save` does the same from the command line.

The flow for each release is then:

1. Bump the [[crate version]], and the [[wire version]] if needed, when you start on the next version.
2. Change the API.
3. Save the snapshot with `WW_API_SAVE=1`.
4. Commit the snapshot together with the change.

A failing test names the command that saves the snapshot. Upgrading WireWeaver alone never makes the test fail. The
checker leaves out, on both sides, a field of the [[API model]] that an older snapshot doesn't have, and a note says so.

`strict(true)` is the other option. It requires some snapshot to compare with, which may be the previous version's,
and suits a crate that saves a snapshot only when it releases. It also requires a reason on every
`#[no_unit_hint]`. The two options can be set together.

## Recipes, CI and a hook

Three recipes in the project's `justfile` cover daily use: `api-check` runs the test on its own, `api-save` saves the
current version's [[snapshot]], and `setup` turns on the hook below:

```just
# compare the API with its snapshots
api-check:
    cargo test -p my_device_api --test evolution

# save the snapshot of the current version, then commit api_snapshots/ with the change
api-save:
    WW_API_SAVE=1 cargo test -p my_device_api --test evolution -- --nocapture

setup:
    git config core.hooksPath .githooks
```

In CI, the check runs right after the toolchain is set up. A project whose `.cargo/config.toml` builds for an MCU
by default passes `--target` with the host's triple there:

```yaml
      - name: API evolution check
        run: just api-check
```

The pre-commit hook is a tracked file, `.githooks/pre-commit`, marked executable and turned on once per clone by
`just setup`. It runs only when the commit touches the [[API crate]]:

```sh
#!/bin/sh
# API evolution check, only when the commit touches the API crate
git diff --cached --quiet -- my_device_api && exit 0
exec just api-check
```

The hook checks the working tree, as `cargo test` would, not only what is staged. `git commit --no-verify` skips it
for a work-in-progress commit, and CI still checks.

## A released snapshot never changes

The checker can't tell whether a version was released, so it lets you refresh the current version's [[snapshot]]. Git
knows what was released, since a project tags its releases. A few lines before the hook's `exec` line refuse a
commit that changes a snapshot already in a tag:

```sh
# a snapshot in a release tag never changes: bump the version instead
for f in $(git diff --cached --name-only --diff-filter=MD -- my_device_api/api_snapshots); do
    if [ -n "$(git tag --contains "$(git log -1 --format=%H -- "$f")")" ]; then
        echo "$f is released and never changes: bump the version in my_device_api/Cargo.toml" >&2
        exit 1
    fi
done
```

## A crate with several roots

A crate that keeps several [[wire lines|wire line]] has one API root per line, as
[Several wire lines](multi_line_host.md) builds. The checker then checks root by root. It compares each root from source
with its own latest [[snapshot]], under its name and [[wire version]]. The temperature logger's crate at 4.0.0 has roots
for lines 2 and 3, and line 1 is retired:

```ww
--8<-- "docs/generated/thermo/check_roots.txt"
```

The [[crate version]] is one for all roots, so you bump it for the root that needs the most. A type that several roots
reach and that changed is listed once more at the end, with every line it changed on. A root that the crate no longer
lists, while it has snapshots, is a line leaving the crate. That is a breaking crate bump, and `ww api save` records
it in a `.removed` file, the last line of the transcript above.

With `require_current(true)`, a root that changed since its latest snapshot needs a file of the current version. A
root unchanged since an older version's snapshot needs none. All roots load with one cache of the crates
read, so the dependencies' sources are walked once per check. `Check::cache` shares that cache between checks, also
on other threads; it drops a load as soon as a file it read has changed.

## Where to go next

* [Snapshots](snapshots.md) explains what a [[snapshot]] holds, how its files are named and where the checker finds one.
* [Several wire lines](multi_line_host.md) builds a crate and a host with several [[wire lines|wire line]].
