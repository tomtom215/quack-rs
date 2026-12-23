#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Separate workspace so the tools feature cannot mask SDK-only unification.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
mkdir -p target
client=$(mktemp -d target/registrar-client.XXXXXXXX)
trap 'rm -r -- "$client"' EXIT
cp -R scripts/registrar-client/{Cargo.toml,src} "$client/"
# Reuse the audited dependency versions. Only the local package graph changes.
cargo check --locked -p quack-rs-tools --lib
cp Cargo.lock "$client/"
cargo check --offline --manifest-path "$client/Cargo.toml"
for features in '' sdk tools sdk,tools; do
    cargo run --frozen --manifest-path "$client/Cargo.toml" --features "$features"
done
