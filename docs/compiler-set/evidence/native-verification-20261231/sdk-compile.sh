#!/usr/bin/env bash
# Run with the pinned build SDK on PATH and the Rust dependencies cached.
set -euo pipefail
src=$(realpath "$1")
out=$(realpath -m "$2")
probe=$(realpath "$(dirname "$0")/sdk-cost.rs")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$src"
export CARGO_BUILD_BUILD_DIR="$work/build"
cargo build --release --manifest-path crates/lustr-metadata-sdk/Cargo.toml \
    --locked --offline --target-dir "$work/target"
deps=()
for dir in "$CARGO_BUILD_BUILD_DIR"/release/build/*/*/out; do
    deps+=(-L "dependency=$dir")
done
libs=("$CARGO_BUILD_BUILD_DIR"/release/build/lustr-metadata-sdk/*/out/liblustr_metadata_sdk-*.rlib)
test "${#libs[@]}" = 1 && test -f "${libs[0]}" || exit 1
rustc --edition=2024 -O "$probe" "${deps[@]}" \
    --extern lustr_metadata_sdk="${libs[0]}" \
    --extern lustr_metadata_sdk="${libs[0]%.rlib}.rmeta" -o "$out"
