#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
#
# Runs the feature/target combinations CI runs, locally, in one command.
#
# CI's matrix is wider than the obvious "default + all features": in particular
# it builds with `bundled-test` *without* `duckdb-1-5`, and it compiles the lib
# for `wasm32-unknown-emscripten`. Both caught defects that every other
# combination compiled through:
#
#   - a `#[test]` calling a `duckdb-1-5`-gated method with no `cfg` gate breaks
#     `--features bundled-test` alone and nothing else;
#   - `1 << 37` in a `usize` const is a const-eval overflow only where pointers
#     are 32 bits, i.e. wasm32 — a target DuckDB's own extension CI builds.
#
# Usage:
#   scripts/check-matrix.sh            # compile checks + lints (fast)
#   scripts/check-matrix.sh --tests    # ...and run the test suites (slow, needs disk)
#
# The wasm32 legs are skipped with a notice if the target is not installed:
#   rustup target add wasm32-unknown-emscripten

set -uo pipefail
cd "$(dirname "$0")/.." || exit 1

# CI sets these globally, which promotes every warning to an error. Without
# them a plain `cargo check` here passes on code CI rejects -- an unnecessary
# `unsafe` block in a test is a warning locally and a build failure there.
export RUSTFLAGS="${RUSTFLAGS:--D warnings}"
export RUSTDOCFLAGS="${RUSTDOCFLAGS:--D warnings}"

run_tests=0
[[ "${1:-}" == "--tests" ]] && run_tests=1

failures=0
run() {
    local output
    printf '%-70s ' "$*"
    if output=$("$@" 2>&1); then
        echo 'ok'
    else
        echo 'FAILED'
        printf '%s\n' "$output" | tail -40
        failures=$((failures + 1))
    fi
}

# Keep package selection explicit. The SDK and tools have different feature
# sets, and a root-only test run misses the tools package entirely.
check_targets() {
    run cargo clippy "$@" --all-targets -- -D warnings
    run cargo check "$@" --all-targets
    if (( run_tests )); then
        run cargo test "$@" --all-targets
    fi
}

echo '── formatting, lints and native targets ─────────────────────────────────'
run cargo fmt --all -- --check
run bash scripts/check-registrar-client.sh
check_targets --workspace
for feature in duckdb-1-5 duckdb-1-5-3 duckdb-1-5-4 duckdb-2-0 capi-v2-unstable; do
    check_targets -p quack-rs --features "$feature"
done

# Keep the base bundled build separate to catch missing feature gates.
check_targets -p quack-rs-tools --features bundled-test
check_targets -p quack-rs-tools --features bundled-test,duckdb-1-5-4
check_targets -p quack-rs-tools --features bundled-test,duckdb-2-0
check_targets -p quack-rs-tools --all-features
if [[ -n "${DUCKDB_LIB_DIR:-}" ]]; then
    check_targets -p quack-rs-tools --features bundled-test-prebuilt,duckdb-2-0
else
    echo 'bundled-test-prebuilt: DUCKDB_LIB_DIR not set — SKIPPED'
fi

echo '── 32-bit target (const-eval and pointer-width differences) ─────────────'
if rustup target list --installed 2>/dev/null | grep -Fx wasm32-unknown-emscripten >/dev/null; then
    wasm=(cargo check -p quack-rs --lib --target wasm32-unknown-emscripten)
    run "${wasm[@]}"
    run "${wasm[@]}" --features duckdb-2-0
    run "${wasm[@]}" --features capi-v2-unstable
else
    echo 'wasm32-unknown-emscripten not installed — SKIPPED'
    echo '  rustup target add wasm32-unknown-emscripten'
fi

echo '── docs ─────────────────────────────────────────────────────────────────'
run cargo doc --workspace --no-deps --features duckdb-2-0
run cargo doc -p quack-rs --no-deps --all-features
if (( run_tests )); then
    run cargo test --workspace --doc --features duckdb-2-0
    run cargo test -p quack-rs --doc --features capi-v2-unstable
else
    echo 'Test suites skipped. Re-run with --tests to include them.'
fi

echo '── repository consistency (offline) ─────────────────────────────────────'
run python3 scripts/check-workflow-expressions.py
run python3 scripts/check-ci-aggregate.py
run python3 scripts/check-action-pins.py
run python3 scripts/test-ci-guards.py
run python3 scripts/check-release-metadata.py
run python3 scripts/test-release-guards.py
run python3 scripts/sync-book-changelog.py --check
run python3 scripts/generate-sitemap.py --check

echo '── upstream drift guards ────────────────────────────────────────────────'
for guard in abi-table platform-table spdx-list msrv-vs-duckdb-ci; do
    printf '%-70s ' "scripts/check-$guard.py"
    if out=$(python3 "scripts/check-$guard.py" 2>&1); then
        echo 'ok'
    elif [[ $? -eq 2 ]]; then
        echo 'SKIPPED (upstream unreachable)'
    else
        echo 'FAILED'
        printf '%s\n' "$out" | tail -12
        failures=$((failures + 1))
    fi
done

echo
if (( failures )); then
    echo "$failures check(s) failed."
    exit 1
fi
echo 'All checks passed.'
