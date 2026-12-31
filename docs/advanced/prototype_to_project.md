---
level: advanced
---

# From a prototype to a project

A prototype [built at start](run_time_registry.md) has no [[API crate]]. Its API exists only in the calls of the firmware and in the model that the device sends. That is enough to try things out, but a product needs more: a trait that the compiler checks the firmware against, a [[snapshot]] that `ww api check` compares later versions with, and typed [[client]]s.

`ww api trait` prints that crate from the device. The command reads the model and writes the Rust source that describes the same API, so you don't copy names, units, and ranges by hand.

## Printing the crate

Suppose that a prototype of an oven registers these items:

```rust
--8<-- "crates/tools/wire_weaver_cli/tests/it/trait_print.rs:prototype"
```

Connect the board and name a directory for the crate:

```sh
ww api trait --out oven_api
```

The command connects like every other device command, so `--rtt`, `--udp`, and the settings of `ww.toml` work the same way. It writes `Cargo.toml` and `src/lib.rs`, and it never overwrites a file. Without `--out` it prints only `lib.rs`. This is the source for the oven:

```rust
--8<-- "docs/generated/api_trait/oven.rs"
```

The manifest keeps the version of the device's API and names the crates that the trait uses:

```toml title="Cargo.toml"
--8<-- "docs/generated/api_trait/oven.toml"
```

Every item keeps its name, its number, its type, and its documentation. A unit becomes a type of `ww_si`, and the range of a property becomes the bounds of that type. The crate also keeps the name and the version that the device reports, because they identify the API.

A device isn't needed when its model is in a file. The command also takes a [[snapshot]] (`.ron`) or a bundle that a client cached (`.ww`):

```sh
ww api trait api_snapshots/oven_0_1_0.ron --out oven_api
```

## What the model doesn't tell

The model describes what a client needs, which is less than a source file holds. The command prints a note for each gap that needs a decision. For the oven it prints:

```text
--8<-- "docs/generated/api_trait/notes.txt"
```

These are the gaps to expect:

| Missing in the model | What the command prints | What you do |
|---|---|---|
| The [[effect]] of an item, when the API was built at start. | `#[effect(edit)]` on the trait. | Give a method that moves something `#[effect(actuate)]`, and one that only reads `#[effect(read)]`. |
| The value of a field's `#[default]`. | The zero of the field's type, or a value within its bounds. | Write the value that an older peer should be read with. |
| The name of a type alias. | The type itself. | Add an alias where a type repeats. |
| The version that renamed an item. | `#[moved_from]` with the previous wire line. | Correct the version. |
| Where a crate of your own comes from. | Its version only. | Write its path or its Git address in `Cargo.toml`. |

Some models have a part that a trait can't declare, such as a codec of the API's own crate. The command then stops with an error that names the part. It never leaves an item out silently.

## Continuing with the project

1. Run `cargo check` in the new crate. This fetches its dependencies and writes the `Cargo.lock` that the next commands read.
2. Read the trait, and work through the notes.
3. Run `ww api save oven_api`. The snapshot records the API as the prototype served it, and `ww api diff` shows what you changed since.
4. Run `ww api scaffold oven_api` to get the [[server]]: a struct, a stub for each [[handler]], and the `ww_codegen!` call.
5. Move the code of the prototype into the stubs. A cell becomes a field of the server, and a method becomes a handler.
6. Move the [[wire version]] in `Cargo.toml` to `w1.0` at the first release. A prototype is on the [design line](../evolution/versions.md#w0-the-design-line) `w0`, which promises nothing between two versions.

Programs that use the prototype by name, such as a Python script, keep working with the new firmware as long as the names and types stay the same. [Folder structure](../api/folder_structure.md) shows where the firmware and the driver go.

## Devices with a generated server

The command isn't limited to prototypes. Every device that sends its [[introspection]] data has the same kind of model, so you can print the trait of a board whose source you don't have. Traits and types of other crates, such as those of the standard library, are named by their path and become dependencies.

A device may leave out a definition that its host is expected to know from a snapshot. When no snapshot on the PC has it, the error names the crate and the version, and `ww api fetch` gets it.
