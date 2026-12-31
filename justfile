# `just jobs=N <recipe>` caps build and test parallelism for that run (test, test-all, lint, check and anything
# they call); unset (the default) leaves CARGO_BUILD_JOBS / NEXTEST_TEST_THREADS as inherited, or as cargo's own
# default (the CPU count, a number maturin can read too) when not set (tpm's gate sets them itself for its own runs).
jobs := ""
export CARGO_BUILD_JOBS := if jobs != "" { jobs } else { env_var_or_default('CARGO_BUILD_JOBS', num_cpus()) }
export NEXTEST_TEST_THREADS := if jobs != "" { jobs } else { env_var_or_default('NEXTEST_TEST_THREADS', 'num-cpus') }

# The book kit: cards, glossary, abbreviations, lexers, figures, the footer stamp and the `vz` command, with its
# tested Zensical pinned as an extra, so this one pin covers both. A commit not yet released, taken by git: uv builds
# its Rust part once per commit (vhrd_zensical's README, "Use in a book").
kit := "vhrd-zensical[zensical]==0.5.0"

# List all available targets
default:
    @just --list

# The tests. `just test`: all of them (test-all), the gate run before merging. `just test --changed`: only the
# workspace crates changed against main and the crates that depend on them, what to run before opening a PR
# (uses our internal tooling when available, otherwise falls back to the full suite).
test *flags:
    {{ if flags == "--changed" { "changedtests run" } else { just_executable() + " test-all " + flags } }}

# Test everything
test-all:
    cargo nextest run --workspace --no-fail-fast
    # doctests: nextest doesn't run them, so plain cargo test for this one case
    cargo test --workspace --doc
    # a server built as a firmware is, without ww_client_server's multi and streams, refuses their requests (SRV-60)
    just test-lean-server
    # a device with the short link setup of a small firmware (CBUS-2)
    just test-brief-device
    # a program with the client's default features reaches a device the hub holds (CLT-39)
    just test-default-client
    # the slots of a schedule with and without the start that sets itself (CBUS-23)
    just test-slot-servo
    # the client's CAN backends, SocketCAN and gs_usb, which no workspace member turns on (TR-6)
    cargo nextest run -p wire_weaver_client --features socketcan,gs_usb -E 'test(/can::/)'
    # the client's serial line, which no workspace member turns on (TR-7)
    cargo nextest run -p wire_weaver_client --features uart -E 'test(/^uart::/)'
    # the conformance corpus through Python (TEST-23)
    just test-conformance-py
    # the Python module by itself: quantities, a local socket, an API as data (TOOL-27)
    just test-module-py
    just test-native-py
    # the thermometer's Python scripts, the book's Python outputs
    just test-thermometer-py
    # the logic analyzer's Python scripts, the book's streams and observing outputs
    just test-capture-py
    # the blinky example's Python script, the book's Python output of chapter 1.9
    just test-blinky-py
    # the bench supply example's pytest bench (EX-19)
    just test-bench-supply-py
    # the shared bench example's Python monitor through the ww hub (A10)
    just test-shared-bench-py
    # the docs site's Markdown extensions (the `bits` fence)
    uv run --group dev pytest -q docs_ext
    # ww_lz4's blocks decoded by C liblz4
    just test-lz4-c
    # the fuzz targets' seeds replayed, a smoke run (TR-26)
    just test-fuzz-smoke
    # ww_ecc_flash's read modes on a simulated flash (mcu/ workspace)
    just test-ecc-flash
    # wire_weaver_can_mcan's queues (mcu/ workspace)
    just test-can-mcan
    # the wasm module images on wasefire-interpreter and wasmi (crates/device/ww_wasm/ workspace, nightly)
    just test-wasm
    # facade!'s compile errors (CLT-64): trybuild, too slow for nextest's hang limit
    just test-facade-ui
    # the client alone, as a downstream crate builds it: no dev-dependency or workspace member adds tokio features
    cargo check -p wire_weaver_client --lib
    # a shared item's handler that takes &mut self doesn't compile (SRV-65): trybuild, as above
    just test-shared-ui
    # what wire_version!, source_bundle! and own_snapshot! refuse at compile time (EVO-91): trybuild, as above
    just test-derive-ui
    # the crates `ww api trait` prints compile (SRV-128)
    just test-printed-crates
    # no f32, f64 or 128-bit code from ww_si's device operations where a firmware didn't opt into floats (TEST-33)
    just no-float-guard
    # an async server's event queue carries no part it doesn't use (SRV-66)
    just queue-guard
    # docs/generated/compare_wire_formats/ not stale (EX-20); excluded workspace, so not covered by the nextest run above
    just test-wire-sizes
    # the book's frame and figures (book_checks.toml), by the kit's vz check over the assembled pages
    just book-check

# A server with ww_client_server built without `multi` and `streams`, as in a firmware, refusing the corpus's multi,
# credit sink and Ack requests as not supported (SRV-60); alone, since a workspace build turns the features on. Then
# with `brief-paths`, which passes over crate names
test-lean-server:
    cargo nextest run -p lean_server --run-ignored all
    cargo nextest run -p lean_server --run-ignored all --features brief-paths

# A device whose link keeps nothing of the host and which serves no Chorus role, as a bootloader is built (CBUS-2)
test-brief-device:
    cargo nextest run -p ww_device --features chorus,brief-link

# The slots of a schedule with the start offset that sets itself, and without it: a workspace build turns `slot-servo` on
test-slot-servo:
    cargo nextest run -p ww_device --features slot-servo -E 'test(/^can::/)'
    cargo nextest run -p ww_device --features schedule -E 'test(/^can::/)'

# A program built alone with wire_weaver_client's default features reaches a device the hub holds (CLT-39); a
# workspace build turns the `hub` feature on for it
test-default-client:
    cargo build -p default_client
    cargo nextest run -p hub_reconnect --run-ignored only -E 'binary(default_build)'

# ww_ecc_flash's zeros and strict reads on a simulated flash, with each family's word size
[working-directory('mcu')]
test-ecc-flash:
    cargo test -q -p ww_ecc_flash --features stm32h7
    cargo test -q -p ww_ecc_flash --features stm32g0

# wire_weaver_can_mcan's queues of received frames, TX stamps and redundant buses, for each chip family
[working-directory('mcu')]
test-can-mcan:
    cargo test -q -p wire_weaver_can_mcan --features h7,redundant
    cargo test -q -p wire_weaver_can_mcan --features g0,redundant
    cargo test -q -p wire_weaver_can_mcan --features g0,redundant,tx-waits
    cargo test -q -p wire_weaver_can_mcan --features h7,redundant,hold
    cargo test -q -p wire_weaver_can_mcan --features g0,redundant,hold
    cargo test -q -p wire_weaver_can_mcan --features g0,hold,tx-waits
    cargo test -q -p wire_weaver_can_mcan --features g0,slot-servo

# ww_wasm's module ABI and both interpreters running the example images in a mount slot (SRV-85)
[working-directory('crates/device/ww_wasm')]
test-wasm:
    cargo test -q --features wasefire,wasmi

# The host the committed module images are built and compared on byte for byte (docs/advanced/wasm_slot.md):
# LLVM's wasm32 backend orders and inlines functions differently by host, even from the identical rustc commit and
# LLVM version, so a build elsewhere wouldn't match what CI (ubuntu-latest, x86_64) compares.
wasm-modules-canonical-host := "x86_64-unknown-linux-gnu"

# Build the wasm module example (examples_mcu/wasm_module) into `out` (default: the B135B firmware's modules/):
# wasm_module_api and wasm_module_api_evolved, each with wasefire-interpreter's side table (SRV-85). Refuses to
# write `out` on a host other than wasm-modules-canonical-host, since the images it would write wouldn't match
# what check-wasm-modules compares in CI (docs/advanced/wasm_slot.md).
wasm-modules-host := `rustc -vV | sed -n 's/^host: //p'`
wasm-modules out="examples_mcu/usb_stm32h725ig/modules":
    {{ if wasm-modules-host == wasm-modules-canonical-host { "true" } else { error("wasm-modules writes the committed module images only on " + wasm-modules-canonical-host + " (this host: " + wasm-modules-host + "): LLVM's wasm32 backend orders and inlines functions differently by host, so images built here wouldn't match what check-wasm-modules compares in CI. See docs/advanced/wasm_slot.md.") } }}
    cd examples_mcu/wasm_module && cargo build -q --release
    cd examples_mcu/wasm_module && cargo build -q --release --no-default-features --features evolved --target-dir target/evolved
    mkdir -p {{ out }}
    cd crates/device/ww_wasm && cargo run -q --features wasefire --bin ww-wasm-prepare -- ../../../examples_mcu/wasm_module/target/wasm32-unknown-unknown/release/wasm_module.wasm {{ justfile_directory() }}/{{ out }}/calc.wasm
    cd crates/device/ww_wasm && cargo run -q --features wasefire --bin ww-wasm-prepare -- ../../../examples_mcu/wasm_module/target/evolved/wasm32-unknown-unknown/release/wasm_module.wasm {{ justfile_directory() }}/{{ out }}/calc_evolved.wasm

# The committed module images are the ones examples_mcu/wasm_module builds now. On wasm-modules-canonical-host
# (CI's host) this is byte for byte: `just wasm-modules` refreshes them there. Elsewhere LLVM's wasm32 backend
# orders and inlines functions differently by host (docs/advanced/wasm_slot.md), so ww-wasm-compare instead checks
# the parts that don't depend on that: imports and exports (by name, not by the index a different function count
# renumbers), the data segments and the `ww_model` custom section, byte for byte.
check-wasm-modules:
    cd examples_mcu/wasm_module && cargo build -q --release
    cd examples_mcu/wasm_module && cargo build -q --release --no-default-features --features evolved --target-dir target/evolved
    mkdir -p target/wasm-modules
    cd crates/device/ww_wasm && cargo build -q --features wasefire --bin ww-wasm-prepare --bin ww-wasm-compare
    crates/device/ww_wasm/target/debug/ww-wasm-prepare examples_mcu/wasm_module/target/wasm32-unknown-unknown/release/wasm_module.wasm target/wasm-modules/calc.wasm
    crates/device/ww_wasm/target/debug/ww-wasm-prepare examples_mcu/wasm_module/target/evolved/wasm32-unknown-unknown/release/wasm_module.wasm target/wasm-modules/calc_evolved.wasm
    crates/device/ww_wasm/target/debug/ww-wasm-compare --host {{ wasm-modules-host }} --canonical-host {{ wasm-modules-canonical-host }} target/wasm-modules/calc.wasm examples_mcu/usb_stm32h725ig/modules/calc.wasm
    crates/device/ww_wasm/target/debug/ww-wasm-compare --host {{ wasm-modules-host }} --canonical-host {{ wasm-modules-canonical-host }} target/wasm-modules/calc_evolved.wasm examples_mcu/usb_stm32h725ig/modules/calc_evolved.wasm

# facade! and facade_line!: what they accept and their compile errors (CLT-64), with trybuild; TRYBUILD=overwrite to update
test-facade-ui:
    cargo test -q -p wire_weaver_client --test facade_ui -- --ignored

# a shared item (receiver_model) whose handler takes &mut self is a compile error (SRV-65), with trybuild;
# TRYBUILD=overwrite to update
test-shared-ui:
    cargo test -q -p shared_handlers --test shared_ui -- --ignored

# what wire_version!, source_bundle! and own_snapshot! refuse at compile time (EVO-91), with trybuild;
# TRYBUILD=overwrite to update
test-derive-ui:
    cargo test -q -p derive_compile_fail --test derive_ui -- --ignored

# cargo check of crates that `ww api trait` prints (SRV-128): too slow for nextest's hang limit
test-printed-crates:
    cargo test -q -p wire_weaver_cli --test it -- --ignored trait_print::printed_crates_compile

# ww_lz4's blocks of a few streams decoded by C liblz4 (python-lz4 with the earlier bytes as dictionary)
test-lz4-c:
    cargo run -q -p ww_lz4 --example liblz4_vectors | uv run -q --script crates/model/ww_lz4/tests/liblz4/check.py

# The conformance corpus through Python (TEST-23): wire_weaver_py of this checkout as the `wire_weaver` module
[working-directory('tests/conformance_py')]
test-conformance-py:
    uv run --group dev pytest -q tests

# The Python module by itself (TOOL-27, TOOL-46, TOOL-47, TOOL-49): quantities, a server process on a local socket, an
# API as data, mount slots
[working-directory('tests/python_module')]
test-module-py:
    uv run --group dev pytest -q tests

# An extension module of its own that holds wire_weaver_py's classes (TOOL-48)
[working-directory('tests/python_native')]
test-native-py:
    uv run --group dev pytest -q tests

# The thermometer's Python scripts against its simulated device, their output checked against docs/generated/
[working-directory('examples/thermometer_py')]
test-thermometer-py:
    uv run --group dev pytest -q tests

# The logic analyzer's Python scripts against its simulated device, their output checked against docs/generated/
[working-directory('examples/capture_py')]
test-capture-py:
    uv run --group dev pytest -q tests

# The blinky example's Python script against its simulated device, its output checked against docs/generated/
[working-directory('examples/blinky_dyn_py')]
test-blinky-py:
    uv run --group dev pytest -q tests

# The bench supply example's pytest bench (EX-19): wire_weaver_py of this checkout as the `wire_weaver` module,
# against bench_supply_hub_device (the ww hub and a simulated bench supply), no real hardware needed; and its
# scripts against the simulated device, their output checked against docs/generated/
[working-directory('examples/bench_supply_py')]
test-bench-supply-py:
    uv run --group dev pytest -q tests

# The shared bench example's Python monitor (A10) against shared_bench_hub_device (the ww hub, the simulated fixture
# and a sweep holding bus 0), its output checked against docs/generated/
[working-directory('examples/shared_bench_py')]
test-shared-bench-py:
    uv run --group dev pytest -q tests

# Fill in the golden bytes of new conformance cases ("bytes": "?") from the derive and write docs/serdes/conformance_matrix.md (TEST-23)
conformance-update:
    CONFORMANCE=update cargo nextest run -p conformance shapes
    CONFORMANCE=update cargo nextest run -p conformance corpus
    CONFORMANCE=update cargo nextest run -p conformance report

# Fill in the golden bytes of new dispatch_golden cases ("request"/"reply"/an event "?") from the sync server, and of new client requests (TEST-31)
dispatch-golden-update:
    DISPATCH_GOLDEN=update cargo nextest run -p dispatch_golden corpus client_requests

# Observe cells under miri: the ring's writer and reader on two threads over many interleavings (about a minute), and
# the slots and rings of the client for firmware (CLT-14, CLT-127): a dropped call, the loop and the caller on two threads,
# the unsafe code of the registry's C interface (SRV-126);
# shrink_wrap's SeriesCells round trips run under miri in its own repository (`just miri` there)
miri:
    cargo +nightly-2026-11-19 miri test -p ww_stream --features std --lib in_place
    MIRIFLAGS="-Zmiri-many-seeds=0..16" cargo +nightly-2026-11-19 miri test -p ww_stream --features std --lib cells_tests
    MIRIFLAGS="-Zmiri-many-seeds=0..8" cargo +nightly-2026-11-19 miri test -p ww_device --features client-streams --lib -- client::slot client::ring client::lend
    cargo +nightly-2026-11-19 miri test -p ww_registry_c --features std --lib

# The static library of the registry's C interface (SRV-126) for each kind of core, beside its header in
# target/registry-c/out
registry-c *targets='thumbv6m-none-eabi thumbv7m-none-eabi thumbv7em-none-eabihf thumbv8m.main-none-eabihf riscv32imc-unknown-none-elf':
    #!/usr/bin/env bash
    set -euo pipefail
    rustup target add {{ targets }}
    out=target/registry-c/out
    mkdir -p "$out"
    cp crates/device/ww_registry_c/include/ww_registry.h "$out/"
    for target in {{ targets }}; do
        RUSTFLAGS='--cfg sha2_backend_soft="compact"' cargo rustc -q --locked -p ww_registry_c --lib --crate-type staticlib --profile registry-c --features port-lock,panic-handler --target "$target" --target-dir target/registry-c
        mkdir -p "$out/$target"
        cp "target/registry-c/$target/registry-c/libww_registry_c.a" "$out/$target/"
    done

# Where TLC (tla2tools.jar) and a Java runtime (jre/) are, for the TLA+ models
tla := env_var_or_default('TLA_HOME', env_var('HOME') / ".cache/tla")
# Memory for TLC; a large configuration keeps the rest of its states on disk
tla_heap := "2g"

# The model of how redundant CAN merges its buses, and each known fault with its fix off (models/redundant_can/README.md)
model-redundant-can:
    @if [ -f "{{tla}}/tla2tools.jar" ] && [ -x "{{tla}}/jre/bin/java" ]; then just model-redundant-can-all; else echo "skipped: TLC missing"; fi

[private]
model-redundant-can-all: (model-redundant-can-one "two_buses_off") (model-redundant-can-one "two_buses_split") (model-redundant-can-one "two_buses_breaks") (model-redundant-can-one "two_buses_wrap") (model-redundant-can-one "three_buses") (model-redundant-can-one "two_buses_stop") (model-redundant-can-one "two_buses_stops") (model-redundant-can-one "two_buses_slots") (model-redundant-can-one "two_buses_stop_slots") (model-redundant-can-one "two_buses_split_slot") (model-redundant-can-one "three_buses_stop") (model-redundant-can-one "three_buses_slots") (model-redundant-can-one "fault_look_again" "12") (model-redundant-can-one "fault_older_first" "12") (model-redundant-can-one "fault_by_clock" "12") (model-redundant-can-one "fault_count_at_off" "12") (model-redundant-can-one "fault_oldest_of_all" "12") (model-redundant-can-one "fault_look_always" "12") (model-redundant-can-one "fault_one_shown" "12") (model-redundant-can-one "fault_stops_wait" "12") (model-redundant-can-one "fault_ages_by_rank" "12") (model-redundant-can-one "fault_slot_waits" "12") (model-redundant-can-one "fault_drops_slots" "12") (model-redundant-can-one "fault_urgent_first" "13")

# TLC exits with 12 when an invariant doesn't hold, and with 13 for a property of a step. A fault_* configuration is for that.
# One configuration of that model; its log, with the counterexample, goes to target/tla
model-redundant-can-one name expected="0":
    #!/usr/bin/env bash
    mkdir -p target/tla; log="$PWD/target/tla/{{name}}.log"; cd models/redundant_can
    "{{tla}}/jre/bin/java" -Xmx{{tla_heap}} -XX:+UseParallelGC -cp "{{tla}}/tla2tools.jar" tlc2.TLC -workers 2 \
        -metadir "../../target/tla/{{name}}" -noGenerateSpecTE -config "{{name}}.cfg" MC.tla > "$log" 2>&1
    got=$?
    echo "{{name}}: $(grep -E 'is violated|distinct states found,|^Finished in' "$log" | tail -n 3 | tr '\n' ' ')"
    if [ "$got" != "{{expected}}" ]; then echo "error: TLC exited with $got, not {{expected}}: see $log" >&2; exit 1; fi

# ww_settings power cuts at every step of every write and erase (release; `just test` samples them in debug)
test-power-cut:
    cargo nextest run -p ww_settings --release --profile power-cut --test power_cut

# Regenerate the WireWeaver and ShrinkWrap logos in docs/assets (light, dark, 2x PNG; needs rsvg-convert)
logos:
    uv run docs/assets/src/logos.py

# What CI checks besides the tests: formatting, manifests, typos, clippy and rustdoc, warnings are errors, then spirit_level
lint:
    cargo fmt --all --check
    cargo sort -w -g --check
    typos
    # cargo's own warnings (manifests, lints tables) are errors too, as in CI (setup-rust-toolchain's build-warnings)
    CARGO_BUILD_WARNINGS=deny cargo clippy --workspace --all-targets -- -D warnings
    CARGO_BUILD_WARNINGS=deny cargo clippy --workspace --all-targets --all-features -- -D warnings
    CARGO_BUILD_WARNINGS=deny RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
    just lint-c
    just spl

# spirit_level's lints of spirit_level.toml, after the book pages are assembled so its link and nav lints see them
spl: book-assemble
    spl check --progress never

# Build the shrink_wrap C runtime and sw_requantize.c (also with SW_NO_F64) on their own, warnings are errors (SW-43, CLT-54); the generated fixed-layout and head+tail C readers are checked in the shrink_wrap repository
lint-c:
    cc -std=c99 -Wall -Wextra -Werror -pedantic -Wconversion -Wsign-conversion -c crates/device/shrink_wrap_c/shrink_wrap.c -o /dev/null
    cc -std=c99 -Wall -Wextra -Werror -pedantic -Wconversion -Wsign-conversion -c crates/device/shrink_wrap_c/sw_requantize.c -o /dev/null
    cc -std=c99 -Wall -Wextra -Werror -pedantic -Wconversion -Wsign-conversion -DSW_NO_F64 -c crates/device/shrink_wrap_c/sw_requantize.c -o /dev/null

# cargo check everything
check: check-core check-mcu check-wasm check-examples-mcu

# cargo check repo root workspace
check-core:
    # Checking core
    @cargo check
    # check ww_device with features used on embedded targets
    @cargo check -p ww_device --features=defmt,embassy-time,timed
    @cargo check -p ww_device --features=defmt,embassy-time,timed,chorus
    @cargo check -p ww_device --features=defmt,embassy-time,timed,chorus,urgent,waiting,arming,send-limit,lock
    @cargo check -p ww_device --features=defmt,embassy-time,arming
    # a bootloader's server: discovery alone, a link that keeps nothing of the host, paths without names
    @cargo check -p ww_device --features=embassy-time,chorus,brief-link,ww_client_server/brief-paths --target thumbv6m-none-eabi
    @cargo check -p ww_device --features=defmt,mounts --target thumbv6m-none-eabi
    @cargo check -p ww_device --features=defmt,embassy-time,timed,waiting,arming,send-limit,lock
    @cargo check -p ww_device --features=defmt,embassy-net,ws,udp
    # firmware's client: its routes, and a bus node that asks others, on a core without compare-and-swap (CLT-127, CLT-130)
    @cargo check -p ww_device -p ww_stream --features ww_device/client-streams,ww_device/embassy-time,ww_device/defmt,portable-atomic/critical-section --target thumbv6m-none-eabi
    @cargo check -p ww_device --features client,chorus,arming,embassy-time,defmt --target thumbv6m-none-eabi
    # a board that arms levels of others and has none of its own (SRV-122)
    @cargo check -p ww_device --features client,arming,embassy-time,defmt --target thumbv6m-none-eabi
    @cargo check -p ww_device --features redundant,defmt --target thumbv6m-none-eabi
    @cargo check -p ww_device --features schedule,defmt --target thumbv6m-none-eabi
    @cargo check -p ww_device --features schedule,redundant,client,urgent
    @cargo check -p ww_device --features slot-servo,redundant,defmt --target thumbv6m-none-eabi
    @cargo check -p ww_device --features tx-waits,defmt --target thumbv6m-none-eabi
    @cargo check -p ww_device --features time-limits,redundant,defmt --target thumbv6m-none-eabi
    # an API built at start: the registry, the sketch over it, and the C interface as its static library is built (SRV-123)
    @cargo check -p ww_registry -p ww_sketch --features ww_registry/defmt,ww_sketch/no-cas --target thumbv6m-none-eabi
    @cargo check -p ww_registry_c --features port-lock,panic-handler --target thumbv6m-none-eabi
    @cargo check -p ww_registry -p ww_sketch -p ww_registry_c --no-default-features --features ww_sketch/no-cas --target thumbv6m-none-eabi
    @cargo check -p ww_device --features rtt-init --target thumbv6m-none-eabi
    @cargo check -p ww_sketch --features rtt-init,no-cas --target thumbv6m-none-eabi
    # the sensor packet example as the node's firmware builds it: no_std, no allocator
    @cargo check -p sensor_packet --no-default-features --target thumbv6m-none-eabi

# cargo check mcu workspace
[working-directory('mcu')]
check-mcu:
    # Checking mcu
    @cargo check --workspace --exclude ww_ecc_flash --exclude wire_weaver_can_mcan
    # ww_ecc_flash and wire_weaver_can_mcan need their MCU family (the G0 one builds in nucleo_g0b1re's can bin)
    @cargo check -p ww_ecc_flash --features nmi-handler --target thumbv6m-none-eabi
    @cargo check -p ww_ecc_flash --features stm32h7 --target thumbv7em-none-eabihf
    @cargo check -p wire_weaver_can_mcan --features h7,defmt --target thumbv7em-none-eabihf
    @cargo check -p wire_weaver_can_mcan --features h7,redundant,defmt --target thumbv7em-none-eabihf
    @cargo check -p wire_weaver_can_mcan --features h7,tx-waits,defmt --target thumbv7em-none-eabihf
    @cargo check -p wire_weaver_can_mcan --features h7,redundant,hold,slot-interrupt,defmt,embassy-stm32/stm32h725ig --target thumbv7em-none-eabihf
    @cargo check -p wire_weaver_can_mcan --features g0,redundant,hold,slot-interrupt,defmt,embassy-stm32/stm32g0b1re --target thumbv7em-none-eabihf
    @cargo check -p wire_weaver_can_mcan --features g0,redundant,slot-interrupt,slot-servo,defmt,embassy-stm32/stm32g0b1re --target thumbv7em-none-eabihf
    @cargo check -p wire_weaver_can_mcan --features g0,redundant,slot-timer,slot-servo,defmt,embassy-stm32/stm32g0b1re --target thumbv7em-none-eabihf
    @cargo check -p wire_weaver_can_mcan --features h7,redundant,slot-timer,slot-servo,defmt,embassy-stm32/stm32h725ig --target thumbv7em-none-eabihf
    # the hardware test of cancelled frames, for both boards
    @cd wire_weaver_can_mcan/hil && cargo check --locked --features b129a --target thumbv6m-none-eabi
    @cd wire_weaver_can_mcan/hil && cargo check --locked --features b135b --target thumbv7em-none-eabihf
    # the bench of a schedule's slots, for both boards
    @cd wire_weaver_can_mcan/hil_slots && cargo check --locked --features b129a --target thumbv6m-none-eabi
    @cd wire_weaver_can_mcan/hil_slots && cargo check --locked --features b135b --target thumbv7em-none-eabihf
    @cd wire_weaver_can_mcan/hil_slots && cargo check --locked --features b129a,two_buses,slot-dma,slot-servo --target thumbv6m-none-eabi
    @cd wire_weaver_can_mcan/hil_slots && cargo check --locked --features b135b,two_buses,slot-dma,slot-servo --target thumbv7em-none-eabihf

# cargo check and clippy the ww_wasm workspace (nightly: wasefire-interpreter) and the wasm module example, and
# cargo check the client of a browser page (CLT-56)
check-wasm:
    # Checking the client for a browser page
    CARGO_BUILD_WARNINGS=deny cargo check -q --locked -p wire_weaver_client --lib --no-default-features --features ws,clock_sync --target wasm32-unknown-unknown
    CARGO_BUILD_WARNINGS=deny cargo check -q --locked -p wire_weaver_client --lib --no-default-features --features byte_stream --target wasm32-unknown-unknown
    # Checking ww_wasm
    cd crates/device/ww_wasm && CARGO_BUILD_WARNINGS=deny cargo clippy -q --all-targets --features guest,wasefire,wasmi -- -D warnings
    cd crates/device/ww_wasm && CARGO_BUILD_WARNINGS=deny cargo clippy -q --lib --features wasefire,wasmi,defmt --target thumbv7em-none-eabihf -- -D warnings
    cd examples_mcu/wasm_module && CARGO_BUILD_WARNINGS=deny cargo clippy -q -- -D warnings
    just check-wasm-modules

check-examples-mcu:
    # Checking examples-mcu
    @just check-examples-mcu-qemu
    @just check-examples-mcu-qemu-m4f
    @just check-examples-mcu-nucleo-h743zi2
    @just check-examples-mcu-nucleo-g0b1re
    @just check-examples-mcu-stm32h725ig
    @just check-examples-mcu-rp2
    @just check-examples-mcu-sketch-rp2
    @just check-examples-mcu-ecc-flash-g0b1
    @just check-examples-mcu-ecc-flash-h7
    @just check-examples-mcu-size-bench-reply

[working-directory('examples_mcu/mcu_qemu_m4f')]
check-examples-mcu-qemu-m4f:
    # Checking mcu_qemu_m4f
    @cargo check

[working-directory('examples_mcu/mcu_qemu')]
check-examples-mcu-qemu:
    # Checking mcu_qemu
    @cargo check
    @cargo check --features flash-async
    @cargo check --features media
    @cargo check --features media-hosts
    @cargo check --features streams
    @cargo check --features framer-keyed
    @cargo check --features timed
    @cargo check --target thumbv6m-none-eabi --features client-async
    @cargo check --target thumbv6m-none-eabi --features registry-live

[working-directory('examples_mcu/nucleo_h743zi2')]
check-examples-mcu-nucleo-h743zi2:
    # Checking nucleo_h743zi2
    @cargo check
    @cargo check --features settings

[working-directory('examples_mcu/nucleo_h743zi2')]
upload-examples-mcu-nucleo-h743zi2:
    mx3 fw upload --bin blinky --release --rename usb_nucleo_h743zi2_blinky

[working-directory('examples_mcu/nucleo_g0b1re')]
check-examples-mcu-nucleo-g0b1re:
    # Checking nucleo_g0b1re
    @cargo check --features usb
    @cargo check --no-default-features --features nucleo_g0b1re,rtt_target
    @cargo check --no-default-features --features nucleo_g0b1re,rtt_target,settings
    @cargo check --features thermometer
    @cargo check --bin nucleo-g0b1re-can-blinky --no-default-features --features b129a_cannify,defmt_rtt,can
    @cargo check --bin nucleo-g0b1re-can-blinky --no-default-features --features b129a_cannify,defmt_rtt,can_stop

[working-directory('examples_mcu/ecc_flash_g0b1')]
check-examples-mcu-ecc-flash-g0b1:
    # Checking ecc_flash_g0b1
    @cargo check --bins

[working-directory('examples_mcu/ecc_flash_h7')]
check-examples-mcu-ecc-flash-h7:
    # Checking ecc_flash_h7
    @cargo check

[working-directory('examples_mcu/size_bench_reply')]
check-examples-mcu-size-bench-reply:
    # Checking size_bench_reply (the runner, and the reply image on Cortex-M0)
    @cargo check
    cd fw && cargo check --features reply,finish_for --target thumbv6m-none-eabi

# Hardware check of ww_ecc_flash on an STM32H725IG: real ECC errors from a scratch flash word programmed twice, read
# in zeros and strict mode; replaces the board's firmware, erases 0x080E0000.. (probe: PROBE_RS_PROBE=VID:PID)
[working-directory('examples_mcu/ecc_flash_h7')]
hw-ecc-flash-h7:
    cargo run --release

# Flash the wasm slot firmware (SRV-85) to B135B with both interpreters, and print its log (probe: PROBE_RS_PROBE=VID:PID)
[working-directory('examples_mcu/usb_stm32h725ig')]
flash-wasm-slot:
    cargo run --release --features wasefire,wasmi --bin stm32h725ig-wasm-slot

# Hardware check of the wasm slot firmware on B135B over USB, flashed by flash-wasm-slot: calls, a reload the client
# relearns, a trap unloading the module, wasmi's fuel, and the numbers of docs/advanced/module_cost.md
hw-wasm-slot:
    cargo nextest run -p wasm_slot --run-ignored only --no-capture

# SocketCAN check on a vcan interface (WW_VCAN, default vcan0), which root adds first:
# ip link add dev vcan0 type vcan && ip link set vcan0 mtu 72 up
hw-vcan:
    cargo nextest run -p wire_weaver_client --features socketcan --run-ignored only -E 'test(/can::socketcan::/) - test(/a_real_controller/)'

# SocketCAN's bit-rate switch on the interface WW_CAN names, up on a bus with another node; needs CAP_NET_ADMIN
hw-socketcan:
    cargo nextest run -p wire_weaver_client --features socketcan --run-ignored only -E 'test(/a_real_controller/)'

[working-directory('examples_mcu/usb_stm32h725ig')]
check-examples-mcu-stm32h725ig:
    # Checking usb_stm32h725ig
    @cargo check
    @cargo check --features wasm-slot --bin stm32h725ig-wasm-slot
    @cargo check --features wasefire,wasmi --bin stm32h725ig-wasm-slot

[working-directory('examples_mcu/sketch_rp2')]
check-examples-mcu-sketch-rp2:
    # Checking sketch_rp2: Pico 2 and Pico, over USB and RTT
    @cargo check
    @cargo check --no-default-features --features pico2,rtt
    @cargo check --target thumbv6m-none-eabi --no-default-features --features pico,usb
    @cargo check --target thumbv6m-none-eabi --no-default-features --features pico,rtt

[working-directory('examples_mcu/rp2')]
check-examples-mcu-rp2:
    # Checking rp2
    @cargo check
    @cargo check --features usb
    @cargo check --features ws_ncm
    @cargo check --features udp_ncm
    @cargo check --features thermometer
    @cargo check --no-default-features --features rtt_target --bin rp2_ww_rtt

# No install or deploy recipe here: ww and the Python wheel are built and installed from vhrdtech/ww_tools
# (`cargo install --git https://github.com/vhrdtech/ww_tools ww`, or `just install` in that repository).
# Recipes below that need a ww for this repository's own work use wire_weaver_cli's example `ww_generic`.

# The examples' and tests' API crates whose snapshots name exact_units and ww_base by version (`save-snapshots`)
api_fixtures := "examples/bench_supply_api examples/blinky_api examples/blinky_api_evolved examples/capture_api examples/console_api examples/settings_api examples/shared_bench_api examples/thermometer_api tests/own_snapshot_api tests/settings_evolution_api tests/thermo_api"

# Save API snapshots of ww_tap, ww_timebase, ww_trace_context, ww_link, ww_client_server, ww_arming and the test fixtures other
# crates' tests read, into each crate's api_snapshots/, with wire_weaver_cli's generic `ww` (the ww_base and ww_stdlib
# crates save theirs in their own repositories). Pass --force to overwrite snapshots of versions that were never
# published.
save-snapshots *args:
    cargo build -q -p wire_weaver_cli --example ww_generic
    for crate in crates/protocol/ww_tap crates/protocol/ww_timebase crates/protocol/ww_trace_context crates/protocol/ww_link crates/protocol/ww_client_server crates/protocol/ww_arming crates/protocol/ww_chorus crates/protocol/ww_chorus_api tests/wire_line_fixture_api tests/skipped_dep_api tests/global_fixture_api tests/array_vec_api {{ api_fixtures }}; do \
        target/debug/examples/ww_generic api save $crate {{ args }} || exit 1; \
    done

pre-commit:
    cargo sort -w -g
    cargo clippy

# Copy the pages of the repositories in book_sources.toml into docs/, from the
# checkouts Cargo.lock pins; the copies are git-ignored (ww_book)
[group('docs')]
book-assemble:
    cargo run -q -p ww_book -- assemble

# The book's frame (book_checks.toml), by the kit's `vz check` over the assembled pages: the nav in level order, a
# level on every page, no page twice, no bare `rust` fence beyond the waived ones, no generated file that no page
# includes, figures inlined with classes only and labelled, beyond the waived ones (also in `just test`)
[group('docs')]
book-check: book-assemble
    uv run --with "{{ kit }}" vz check

# Write the book's generated outputs (docs/generated/) again: every test named `book_output*`, through the
# book_outputs crate; a stale file fails `just test`. Transcripts recorded on a board (`*/board/`) and measurements
# (`measured/`, `just book-budgets`) stay: no test can write them again
[group('docs')]
book-outputs:
    fd -t f -E board -E measured . docs/generated -X rm
    WW_BOOK_OUTPUTS=write cargo nextest run --workspace -E 'test(/book_output/)'
    just book-outputs-wire-sizes
    WW_BOOK_OUTPUTS=write just test-thermometer-py
    WW_BOOK_OUTPUTS=write just test-capture-py
    WW_BOOK_OUTPUTS=write just test-blinky-py
    WW_BOOK_OUTPUTS=write just test-bench-supply-py
    WW_BOOK_OUTPUTS=write just test-shared-bench-py

# Record the budgets the Nomicon pages include (docs/generated/measured/): several minutes; needs
# qemu-system-arm and the Cortex-M targets. Commit the sources first, the record names the commit
[group('docs')]
book-budgets:
    git log -1 --format='commit %h of %cd' --date=format:'%-d %b %Y' > docs/generated/measured/commit.txt
    just flash-budget > docs/generated/measured/flash.txt
    just dispatch-budget > docs/generated/measured/dispatch.txt
    just detail-budget > docs/generated/measured/detail.txt
    git log -1 --format='commit %h of %cd' --date=format:'%-d %b %Y' > docs/generated/measured/detail_commit.txt
    just answers-budget > docs/generated/measured/answers.txt
    git log -1 --format='commit %h of %cd' --date=format:'%-d %b %Y' > docs/generated/measured/answers_commit.txt
    just staged-budget > docs/generated/measured/staged.txt
    git log -1 --format='commit %h of %cd' --date=format:'%-d %b %Y' > docs/generated/measured/staged_commit.txt
    just holds-budget > docs/generated/measured/holds.txt
    git log -1 --format='commit %h of %cd' --date=format:'%-d %b %Y' > docs/generated/measured/holds_commit.txt
    just chorus-budget > docs/generated/measured/chorus.txt
    git log -1 --format='commit %h of %cd' --date=format:'%-d %b %Y' > docs/generated/measured/chorus_commit.txt
    just client-budget > docs/generated/measured/client.txt
    git log -1 --format='commit %h of %cd' --date=format:'%-d %b %Y' > docs/generated/measured/client_commit.txt
    just units-budget > docs/generated/measured/units_fw_z.txt
    just units-budget --profile fw-3 > docs/generated/measured/units_fw_3.txt
    just units-elf > docs/generated/measured/units_elf.txt

# Record the DWT cycles the Nomicon pages include (docs/generated/measured/): on the STM32H725 board behind the J-Link
# PROBE (VID:PID), replacing the board's firmware. Needs probe-rs; no QEMU. Commit the sources first
[group('docs')]
book-cycles probe='1366:0105':
    just dispatch-budget --cycles --no-qemu --probe {{ probe }} --profiles fw-z,fw-3 2>/dev/null | rg -v '^$' > docs/generated/measured/dispatch_cycles.txt
    just units-budget --cycles --no-qemu --probe {{ probe }} 2>/dev/null | sed -n '/^DWT/,/^$/p' > docs/generated/measured/units_cycles_fw_z.txt
    just units-budget --profile fw-3 --cycles --no-qemu --probe {{ probe }} 2>/dev/null | sed -n '/^DWT/,/^$/p' > docs/generated/measured/units_cycles_fw_3.txt

# docs/generated/compare_wire_formats/ (EX-20): compare_wire_formats is excluded from the workspace (its own
# Cargo.lock, so ciborium/prost/wincode/planus/rasn stay out of every other build's lockfile), so it takes
# book_outputs by path and is driven from its own directory instead of through nextest
[working-directory('examples/compare_wire_formats')]
book-outputs-wire-sizes:
    WW_BOOK_OUTPUTS=write cargo run --quiet

# Fails when docs/generated/compare_wire_formats/ is stale (EX-20); part of `just test`
[working-directory('examples/compare_wire_formats')]
test-wire-sizes:
    cargo run --quiet

# Serve the documentation locally; root is a virtual workspace, so the stamp needs --name
[group('docs')]
serve-docs: book-assemble book-check
    uv run --with "{{ kit }}" vz serve --name wire_weaver

# Build the documentation; root is a virtual workspace, so the stamp needs --name
[group('docs')]
build-docs: book-assemble book-check
    uv run --with "{{ kit }}" vz build --name wire_weaver

# Build the documentation with warnings as errors: a link to a missing page, anchor or figure fails; links to
# other sites are not fetched
[group('docs')]
build-docs-strict: book-assemble book-check
    uv run --with "{{ kit }}" vz build --name wire_weaver -- --strict

# Code size of a generated server's method reply on small CPUs (examples_mcu/size_bench_reply), through shrink_wrap's
# size bench runner: `just size-bench-reply --help`, `--fw-features finish_for` (TEST-17)
[working-directory('examples_mcu/size_bench_reply')]
size-bench-reply *args:
    cargo run -q --release -- {{ args }}

# Where a connect's time goes (CLT-79), step by step, empty cache then this PC's: in-process by default; a blinky board
# on USB with `--transport usb`, `--client blocking` or `dynamic`, `--clients 50`; `just connect-bench --help`
connect-bench *args:
    cargo run -q --release -p wire_weaver_client_benchmarks --bin connect_bench -- {{ args }}

# What an authorization hook costs an in-process call (SRV-93): with and without reading the call's arguments
authorize-bench:
    cargo run -q --release -p wire_weaver_benchmarks --bin authorize_bench

# Units firmware budget (TEST-27): ww_si::Fixed against plain fields in instructions (QEMU M3), flash and stack, at the
# shipped firmware's profile; `--qemu-host HOST` runs QEMU there (this PC has none), `--cycles` adds the STM32H725 (DWT)
[working-directory('examples_mcu/fw_budget')]
units-budget *args:
    cargo run -q --release -- {{ args }}

# The ELF proof of the units budget (TEST-27): plain and Fixed code compared per function on M0, M4 and M33, `fw-z` and `fw-3`
[working-directory('examples_mcu/fw_budget')]
units-elf *args:
    cargo run -q --release -- --elf {{ args }}

# Flash budget of a server (TEST-30): the floor and bytes per resource of each kind on Cortex-M0+ at `fw-z` and `fw-3`,
# sync and `use_async`, plus checks for code a firmware shouldn't carry; `--targets T1,T2` for other cores
[working-directory('examples_mcu/fw_budget')]
flash-budget *args:
    cargo run -q --release -- --flash {{ args }}

# What an API built at start takes on a Cortex-M0+ (SRV-123): flash of the image against a server of one method, RAM,
# stack of each step. The second build has the short SHA-256
[working-directory('examples_mcu/mcu_qemu')]
registry-budget profile='fw-z':
    cargo build -q --profile {{ profile }} --target thumbv6m-none-eabi --features registry-live --bin qemu-registry --bin qemu-flash-registry --bin qemu-flash-floor
    size target/thumbv6m-none-eabi/{{ profile }}/qemu-flash-registry target/thumbv6m-none-eabi/{{ profile }}/qemu-flash-floor
    timeout 20 qemu-system-arm -cpu cortex-m3 -machine lm3s6965evb -nographic -semihosting-config enable=on,target=native -kernel target/thumbv6m-none-eabi/{{ profile }}/qemu-registry
    CARGO_TARGET_DIR=target/compact CARGO_TARGET_THUMBV6M_NONE_EABI_RUSTFLAGS='--cfg sha2_backend_soft="compact"' cargo build -q --profile {{ profile }} --target thumbv6m-none-eabi --features registry-live --bin qemu-flash-registry
    size target/compact/thumbv6m-none-eabi/{{ profile }}/qemu-flash-registry
    cargo build -q --profile {{ profile }} --target thumbv6m-none-eabi --features registry --bin qemu-flash-registry
    size target/thumbv6m-none-eabi/{{ profile }}/qemu-flash-registry

# The no-float guard (TEST-33): a fixture firmware calling every device-relevant ww_si operation, built on Cortex-M0 and
# M4F at `fw-z` and `fw-3` with each number-feature set firmware uses; fails on code its group forbids
[working-directory('examples_mcu/fw_budget')]
no-float-guard *args:
    cargo run -q --release -- --guard {{ args }}

# Fails when an async server on one medium (`qemu-media-one`) links a part of the event queue it doesn't use (SRV-66)
[working-directory('examples_mcu/fw_budget')]
queue-guard:
    cargo run -q --release -- --queue-guard

# Flash by inlined frame of a firmware ELF with debug info (TEST-32): crates, dispatcher functions, serdes impls; `--gen FILE` counts resources
[working-directory('examples_mcu/fw_budget')]
flash-attribute elf *args:
    cargo run -q --release -- --attribute {{ absolute_path(elf) }} {{ args }}

# Instructions per request of a server (TEST-30): one request of each kind through the dispatcher of the flash budget's
# `BaseOnly` server on a Cortex-M3 under QEMU at `fw-z` and `fw-3`, sync and `use_async`; `--qemu-host HOST` runs QEMU there,
# `--cycles [--probe-host HOST]` adds DWT cycles on the STM32H725 (replaces the board's firmware)
[working-directory('examples_mcu/fw_budget')]
dispatch-budget *args:
    cargo run -q --release -- --requests {{ args }}

# A refusal with a text detail against a typed one (API-80): flash and stack frame on Cortex-M0+, instructions and stack used
# on a Cortex-M3 under QEMU, at `fw-z` and `fw-3`, sync and `use_async`; `--qemu-host HOST` runs QEMU there
[working-directory('examples_mcu/fw_budget')]
detail-budget *args:
    cargo run -q --release -- --detail {{ args }}

# A constant answer, a list of 16 structs with quantities, encoded on every call against bytes made at build time (SRV-121):
# flash on Cortex-M0+ at `fw-z` and `fw-3`, sync and `use_async`
[working-directory('examples_mcu/fw_budget')]
answers-budget *args:
    cargo run -q --release -- --answers {{ args }}

# Staged properties, a commit and requests at a shared time (API-66) on Cortex-M0+ at `fw-z` and `fw-3`: flash, and the
# instructions and stack of each step through the link, under QEMU; `--qemu-host HOST` runs QEMU there
[working-directory('examples_mcu/fw_budget')]
staged-budget *args:
    cargo run -q --release -- --staged {{ args }}

# Levels armed through the trait `Arming` (SRV-122) at `fw-z` and `fw-3`: flash and static memory of a board on
# Cortex-M0+, then the same on Cortex-M7 too with the instructions and stack of each step, under QEMU
[working-directory('examples_mcu/fw_budget')]
holds-budget *args:
    cargo run -q --release -- --holds {{ args }}

# A Chorus node on CAN (CBUS-3) on Cortex-M0+ at `fw-z` and `fw-3`: flash, and the instructions and stack of each
# message, under QEMU; `--qemu-host HOST` runs QEMU there
[working-directory('examples_mcu/fw_budget')]
chorus-budget *args:
    cargo run -q --release -- --chorus {{ args }}

# A client's request table (CLT-118) on Cortex-M0+: flash against a plain array table; `--qemu-host HOST` runs QEMU there
[working-directory('examples_mcu/fw_budget')]
request-table-budget *args:
    cargo run -q --release -- --request-table {{ args }}

# The client for firmware (CLT-14), blocking and async, on Cortex-M0+ at `fw-z` and `fw-3`: flash, and the instructions, stack and
# memory of a call, under QEMU; `--qemu-host HOST` runs QEMU there. Fails when a client is over its flash limit (`client.rs`)
[working-directory('examples_mcu/fw_budget')]
client-budget *args:
    cargo run -q --release -- --client {{ args }}

# Zero-cost check (TEST-34): API bundle digests and firmware section hashes (every examples_mcu board, `fw-z` and
# `fw-3`) of BASE_DIR, a checkout the caller made, and of this tree, compared; `--boards B1,B2` or `none` builds fewer
[working-directory('examples_mcu/fw_budget')]
zero-cost base_dir *args:
    cargo run -q --release -- --snapshot ../../target/zero-cost/base --tree {{ absolute_path(base_dir) }} {{ args }}
    cargo run -q --release -- --snapshot ../../target/zero-cost/head {{ args }}
    cargo run -q --release -- --compare ../../target/zero-cost/base ../../target/zero-cost/head

# header text:
#     @printf "\033[34m\033[1m%s\033[0m\n" "{{ text }}"

# Install dependencies for fuzzing
deps-ext:
    cargo install cargo-fuzz

# Fuzz ww_framer
[working-directory('fuzz')]
fuzz-framer:
    cargo +nightly-2026-11-19 fuzz run framer-tx-rx -- -max_len=32768

# Fuzz the framer with a frame prefix over a lossy channel (UDP configuration)
[working-directory('fuzz')]
fuzz-framer-lossy:
    cargo +nightly-2026-11-19 fuzz run framer-lossy -- -max_len=32768

# Fuzz the framer with several senders interleaved on one medium, keyed slots (TR-26)
[working-directory('fuzz')]
fuzz-framer-keyed:
    cargo +nightly-2026-11-19 fuzz run framer-keyed corpus/framer-keyed seeds/framer-keyed -- -max_len=4096

# Fuzz UART packets over a line that loses, doubles and changes bytes (TR-7)
[working-directory('fuzz')]
fuzz-uart-line:
    cargo +nightly-2026-11-19 fuzz run uart-line corpus/uart-line seeds/uart-line -- -max_len=4096

# The fuzz targets that replay on stable: their committed seeds and fixed-seed inputs, a short smoke run
[working-directory('fuzz')]
test-fuzz-smoke:
    cargo test -q --lib

# Fuzz the receiving half of a client's link with arbitrary messages
[working-directory('fuzz')]
fuzz-client-receive:
    cargo +nightly-2026-11-19 fuzz run client-receive corpus/client-receive seeds/client-receive -- -max_len=1024

# Fuzz what a board sends to the streams, observed properties and sinks of firmware's client (CLT-127)
[working-directory('fuzz')]
fuzz-client-routes:
    cargo +nightly-2026-11-19 fuzz run client-routes -- -max_len=2048

# Fuzz what a bus node that asks others takes from them (CLT-130)
[working-directory('fuzz')]
fuzz-bus-caller:
    cargo +nightly-2026-11-19 fuzz run bus-caller corpus/bus-caller seeds/bus-caller -- -max_len=1024

# Fuzz a mount slot whose module is replaced while requests are on their way (SRV-129)
[working-directory('fuzz')]
fuzz-mount-reload:
    mkdir -p corpus/mount-reload
    cargo +nightly-2026-11-19 fuzz run mount-reload corpus/mount-reload seeds/mount-reload -- -max_len=512

# Fuzz the link setup hello (EVO-23)
[working-directory('fuzz')]
fuzz-link-hello:
    cargo +nightly-2026-11-19 fuzz run link-hello -- -max_len=64

# ww_tape's fuzz targets, golden files and benchmarks live in vhrdtech/ww_tape, with their recipes in its justfile
