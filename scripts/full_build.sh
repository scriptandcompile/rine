#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

echo "==> [1/12] Cargo fmt"
cargo fmt

echo "==> [2/12] Cargo clippy for rine"
cargo clippy -p rine --target x86_64-unknown-linux-gnu --all-targets -- -D warnings

echo "==> [3/12] Cargo clippy for rine32"
cargo clippy -p rine32 --target i686-unknown-linux-gnu --all-targets -- -D warnings

echo "==> [4/12] Building integration test fixtures (x64 + x86)"
"$SCRIPT_DIR/build-integration-prereqs.sh"

echo "==> [5/12] Running x64 unit tests"
"$SCRIPT_DIR/build-rine-unit-tests.sh"

echo "==> [6/12] Running x86 unit tests"
"$SCRIPT_DIR/build-rine32-unit-tests.sh"

echo "==> [7/12] Running integration tests (x64 fixtures)"
cd "$REPO_ROOT"
RINE_FIXTURE_ARCH=x64 cargo test --test integration -p rine

echo "==> [8/12] Running integration tests (x86 fixtures)"
RINE_FIXTURE_ARCH=x86 cargo test --test integration -p rine

echo "==> [9/12] Enforcing attribute-only DLL metadata"
python3 "$SCRIPT_DIR/check-attribute-metadata.py"

echo "==> [10/12] Updating DLL support data"
python3 "$SCRIPT_DIR/generate-dll-support.py"

echo "==> [11/12] Staging debug and release binaries"
"$SCRIPT_DIR/build-rine.sh"

echo "==> [12/12] Building Debian package"
"$SCRIPT_DIR/build-rine-deb.sh"

echo "Full build completed successfully."
