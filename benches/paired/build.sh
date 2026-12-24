#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Build the same worker against two private source copies.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
export LIBRARY_PATH="${DUCKDB_LIB_DIR:?}:${LIBRARY_PATH:-}"
scratch=$(mktemp -d)
trap 'rm -r -- "$scratch"' EXIT
for label in base candidate; do
    tree=$(realpath "$1")
    shift
    dest="$scratch/$label"
    mkdir "$dest"
    git -C "$tree" ls-files -z | tar -C "$tree" --null -T - -cf - | tar -C "$dest" -xf -
    worker=$dest/crates/quack-rs-tools/examples/paired
    mkdir -p "$worker"
    cp "$here/main.rs" "$here/../engine/src/count.rs" "$worker/"
    flags=()
    if [[ $label == candidate ]]; then
        patch -d "$dest" -p1 < "$here/indices.patch"
        flags=(--cfg candidate)
    fi
    # Workspace-relative fingerprints can collide across worktrees with preserved mtimes.
    touch "$dest/src/lib.rs" "$dest/crates/quack-rs-tools/src/lib.rs"
    cargo rustc --manifest-path "$dest/Cargo.toml" --locked --release -p quack-rs-tools \
        --features bundled-test-prebuilt,duckdb-2-0 --example paired -- \
        '--check-cfg=cfg(candidate)' "${flags[@]}"
    cp "$CARGO_TARGET_DIR/release/examples/paired" "$CARGO_TARGET_DIR/paired-$label"
done
