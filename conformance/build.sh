#!/usr/bin/env bash
# The conformance harness's MinGW cross-build (issue #81, roadmap R9a): each
# case under conformance/cases becomes one x64 guest EXE that runs unchanged
# under `wine` and under rine, and — since issue #95 (roadmap R9e) — the same
# case sources become x86 guest EXEs, mirroring the fixture build lane's
# x64/x86 split. The rine package's `conformance` integration target runs the
# built binaries; it skips the cases of an arch whose binaries were never
# built, the same optional-prerequisite skip the x86 helper lane tells.
#
# The build mirrors the fixture build lane (scripts/build-integration-prereqs.sh):
# one C source per case, static link, console subsystem, and the shared
# rine_test.h output helpers already keep engine output off unimplemented CRT
# imports.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
SRC_DIR="$REPO_ROOT/conformance/cases"
FIXTURE_SRC="$REPO_ROOT/tests/fixtures/src"
BIN_ROOT="$REPO_ROOT/conformance/bin"
CC_X64="${MINGW_CC_X64:-${MINGW_CC:-x86_64-w64-mingw32-gcc}}"
CC_X86="${MINGW_CC_X86:-i686-w64-mingw32-gcc}"

if ! command -v "$CC_X64" &>/dev/null; then
    echo "error: $CC_X64 not found. Install gcc-mingw-w64-x86-64." >&2
    exit 1
fi

build_arch() {
    local arch="$1"
    local cc="$2"
    local bin_dir="$BIN_ROOT/$arch"

    mkdir -p "$bin_dir"
    while IFS= read -r -d '' src; do
        local name
        name="$(basename "$src" .c)"
        echo "  CC  [$arch] $name.c -> $bin_dir/${name}.exe"
        # -lgdi32 mirrors the fixture build lane's link line: the
        # fallback_stub case (issue #82) imports one gdi32 export the run's
        # config file forces onto the registry's fallback stub.
        "$cc" -o "$bin_dir/${name}.exe" "$src" -I"$FIXTURE_SRC" -O1 -static -mconsole -lgdi32
    done < <(find "$SRC_DIR" -type f -name '*.c' -print0 | sort -z)

    # The vendored Wine cases (issue #83, roadmap R9c, then issue #97,
    # roadmap R9g): the upstream source names compile unchanged under the
    # STANDALONE test-framework main the vendored wine/test.h carries. The
    # exes are named for the ports, so the lane and the baseline name them
    # unambiguously beside the synthetic cases.
    echo "  CC  [$arch] wine/thread.c -> $bin_dir/wine_thread.exe"
    "$cc" -o "$bin_dir/wine_thread.exe" "$REPO_ROOT/conformance/wine/thread.c" -I"$REPO_ROOT/conformance/wine/include" -DSTANDALONE -O1 -static -mconsole
    echo "  CC  [$arch] wine/power.c -> $bin_dir/wine_power.exe"
    "$cc" -o "$bin_dir/wine_power.exe" "$REPO_ROOT/conformance/wine/power.c" -I"$REPO_ROOT/conformance/wine/include" -DSTANDALONE -O1 -static -mconsole
}

build_arch x64 "$CC_X64"

# The x86 leg (issue #95, roadmap R9e) stays optional on a host that never
# installed the i686 cross-compiler: the lane tells the same skip story the
# absent `wine` binary already tells when the x86 cases were never built, so
# a missing toolchain must not fail the x64 build.
if command -v "$CC_X86" &>/dev/null; then
    build_arch x86 "$CC_X86"
else
    echo "warning: $CC_X86 not found; the x86 conformance cases stay unbuilt and the lane skips them. Install gcc-mingw-w64-i686 to run them." >&2
fi

echo "Conformance cases built: $BIN_ROOT (x64, and x86 when the i686 toolchain answered)"
