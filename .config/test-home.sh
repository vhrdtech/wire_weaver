#!/bin/sh
# nextest setup script: the tests of a run get a scratch WireWeaver root and state directory and never fetch, so they
# neither read nor change what this machine has (~/.wire_weaver, ~/.local/state/ww).
# RUST_LIB_BACKTRACE=0: errors (anyhow) capture no backtrace even where RUST_BACKTRACE is set, as in CI, so an
# error printed into a book output reads the same everywhere. Panics keep their backtraces.
dir=$(mktemp -d "${TMPDIR:-/tmp}/ww-test-home.XXXXXX")
echo "WIRE_WEAVER_HOME=$dir/wire_weaver" >> "$NEXTEST_ENV"
echo "WW_STATE_DIR=$dir/state" >> "$NEXTEST_ENV"
echo "WW_OFFLINE=1" >> "$NEXTEST_ENV"
echo "RUST_LIB_BACKTRACE=0" >> "$NEXTEST_ENV"
