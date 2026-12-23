#!/usr/bin/env bash
# The conformance harness's MinGW cross-build (issue #81, roadmap R9a): each
# case under conformance/cases becomes one x64 guest EXE that runs unchanged
# under `wine` and under rine. The rine package's `conformance` integration
# target runs the built binaries; it skips this lane's cases when they were
# never built, the same optional-prerequisite skip the x86 helper lane tells.
#
# The build mirrors the fixture build lane (scripts/build-integration-prereqs.sh):
# one C source per case, static link, console subsystem, and the shared
# rine_test.h output helpers already keep engine output off unimplemented CRT
# imports.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
SRC_DIR="$REPO_ROOT/conformance/cases"
BIN_DIR="$REPO_ROOT/conformance/bin/x64"
FIXTURE_SRC="$REPO_ROOT/tests/fixtures/src"
CC_X64="${MINGW_CC_X64:-${MINGW_CC:-x86_64-w64-mingw32-gcc}}"

if ! command -v "$CC_X64" &>/dev/null; then
    echo "error: $CC_X64 not found. Install gcc-mingw-w64-x86-64." >&2
    exit 1
fi

mkdir -p "$BIN_DIR"
while IFS= read -r -d '' src; do
    name="$(basename "$src" .c)"
    echo "  CC  [x64] $name.c -> $BIN_DIR/${name}.exe"
    # -lgdi32 mirrors the fixture build lane's link line: the
    # fallback_stub case (issue #82) imports one gdi32 export the run's
    # config file forces onto the registry's fallback stub.
    "$CC_X64" -o "$BIN_DIR/${name}.exe" "$src" -I"$FIXTURE_SRC" -O1 -static -mconsole -lgdi32
done < <(find "$SRC_DIR" -type f -name '*.c' -print0 | sort -z)

# The vendored Wine case (issue #83, roadmap R9c): the upstream source name
# compiles unchanged under the STANDALONE test-framework main the vendored
# wine/test.h carries. The exe is named for the port, so the lane and the
# baseline name it unambiguously beside the synthetic cases.
echo "  CC  [x64] wine/thread.c -> $BIN_DIR/wine_thread.exe"
"$CC_X64" -o "$BIN_DIR/wine_thread.exe" "$REPO_ROOT/conformance/wine/thread.c" -I"$REPO_ROOT/conformance/wine/include" -DSTANDALONE -O1 -static -mconsole

echo "Conformance cases built: $BIN_DIR"
