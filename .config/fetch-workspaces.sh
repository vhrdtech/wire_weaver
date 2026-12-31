#!/bin/sh
# nextest setup script of layers_lint: fetches what the locks of the workspaces beside the root one pin. Its tests read
# every workspace with `cargo metadata`; a download there holds cargo's lock past the time limit of all of them.
set -eu
for manifest in Cargo.toml mcu/Cargo.toml fuzz/Cargo.toml crates/tools/wire_weaver_tool/Cargo.toml examples_mcu/*/Cargo.toml; do
    (cd "$(dirname "$manifest")" && "${CARGO:-cargo}" fetch --locked --quiet)
done
