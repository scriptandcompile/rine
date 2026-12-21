#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
SRC_DIR="$REPO_ROOT/tests/fixtures/src"
BIN_DIR="$REPO_ROOT/tests/fixtures/bin"
TARGET_32="i686-unknown-linux-gnu"
CC_X64="${MINGW_CC_X64:-${MINGW_CC:-x86_64-w64-mingw32-gcc}}"
CC_X86="${MINGW_CC_X86:-i686-w64-mingw32-gcc}"
WINDRES_X64="${MINGW_WINDRES_X64:-x86_64-w64-mingw32-windres}"
WINDRES_X86="${MINGW_WINDRES_X86:-i686-w64-mingw32-windres}"
DLLTOOL_X64="${MINGW_DLLTOOL_X64:-x86_64-w64-mingw32-dlltool}"
DLLTOOL_X86="${MINGW_DLLTOOL_X86:-i686-w64-mingw32-dlltool}"

assert_unique_fixture_names() {
    local duplicates
    duplicates="$({ find "$SRC_DIR" -type f -name '*.c' -print0 | xargs -0 -n1 basename | sed 's/\.c$//' | sort | uniq -d; } || true)"

    if [[ -n "$duplicates" ]]; then
        echo "error: duplicate fixture source basenames detected under $SRC_DIR" >&2
        echo "these would overwrite each other in tests/fixtures/bin:" >&2
        while IFS= read -r name; do
            [[ -n "$name" ]] && echo "  - ${name}.c" >&2
        done <<< "$duplicates"
        return 1
    fi
}

# The shared-DLL fixtures are built to .dll, not run as .exe; they live in
# their own directory and the guest reaches them through the loader's
# app-directory search.
SHARED_DLL_DIR="$SRC_DIR/shared_dll"

# DLLs that statically import a sibling fixture DLL (issue #16): their
# import tables pin a dependency the loader binds at map time, and the
# import libraries below carry the names of those dependencies.
LINKED_DLLS=(dll_caller dll_broken dll_missing_export)

write_def() {
    local arch="$1"
    local out_dir="$2"
    local def_name="$3"
    local export_name="$4"
    local symbol="$export_name"

    # On i386 the C symbol carries a leading underscore; the export name
    # the loader reads does not.
    if [[ "$arch" == "x86" ]]; then
        symbol="$export_name=_$export_name"
    fi

    printf 'EXPORTS\n    %s\n' "$symbol" > "$out_dir/$def_name.def"
}

build_shared_dll_arch() {
    local arch="$1"
    local cc="$2"
    local dlltool="$3"
    local out_dir="$BIN_DIR/$arch"

    if ! command -v "$dlltool" &>/dev/null; then
        echo "error: $dlltool not found. Install binutils-mingw-w64 for $arch." >&2
        return 1
    fi

    # The fixture kernel32.dll (issue #17: a file an implemented plugin
    # beats) must not sit in the -L'd output dir while the linked DLLs
    # build: MinGW's implicit -lkernel32 resolves it over the system import
    # library, and it exports none of the imports those DLLs need. It is
    # built last, after the only -L link below, and a previous run's copy is
    # removed first so reruns stay clean.
    rm -f "$out_dir/kernel32.dll"

    for src in "$SHARED_DLL_DIR"/*.c; do
        local name
        name="$(basename "$src" .c)"
        if printf '%s\n' "${LINKED_DLLS[@]}" | grep -qx "$name"; then
            continue
        fi
        if [[ "$name" == kernel32 ]]; then
            continue
        fi
        echo "  DLL [$arch] $name.c -> $out_dir/$name.dll"
        # shellcheck disable=SC2086
        "$cc" -shared -o "$out_dir/$name.dll" "$src" -I"$SRC_DIR" -O1
    done

    # Import libraries pinning the DLL-to-DLL chains: the dependency name
    # in the import table is what the loader resolves at map time.
    write_def "$arch" "$out_dir" dll_add dll_add
    "$dlltool" -D dll_add.dll -d "$out_dir/dll_add.def" -l "$out_dir/libdll_add.dll.a"
    write_def "$arch" "$out_dir" dll_ghost dll_ghost
    "$dlltool" -D dll_ghost.dll -d "$out_dir/dll_ghost.def" -l "$out_dir/libdll_ghost.dll.a"
    write_def "$arch" "$out_dir" dll_missing dll_ok_bad
    "$dlltool" -D dll_ok.dll -d "$out_dir/dll_missing.def" -l "$out_dir/libdll_ok.dll.a"

    local name link_lib
    for name in "${LINKED_DLLS[@]}"; do
        link_lib="$name"
        case "$name" in
            dll_caller) link_lib=dll_add ;;
            dll_broken) link_lib=dll_ghost ;;
            dll_missing_export) link_lib=dll_ok ;;
        esac
        echo "  DLL [$arch] $name.c -> $out_dir/$name.dll (imports $link_lib.dll)"
        "$cc" -shared -o "$out_dir/$name.dll" "$SRC_DIR/shared_dll/$name.c" \
            -I"$SRC_DIR" -O1 -L"$out_dir" -l"$link_lib"
    done

    # No -L'd link needs the system kernel32 any more: shadow the import
    # library with the fixture last, beside the guest exes that look it up.
    echo "  DLL [$arch] kernel32.c -> $out_dir/kernel32.dll"
    # shellcheck disable=SC2086
    "$cc" -shared -o "$out_dir/kernel32.dll" "$SHARED_DLL_DIR/kernel32.c" -I"$SRC_DIR" -O1
}

# The binary import library the ordinal import fixture links against (issue
# #21): the `@61 NONAME` entry makes the import lookup table entry carry the
# high bit that names an ordinal number instead of a name, which is the
# shape the loader reads as an ordinal import. The number must match the
# `#[rine_dlls::ordinal(61)]` rine's kernel32 plugin declares for
# GetCurrentProcessId.
build_ordinal_import_lib() {
    local dlltool="$1"
    local out_dir="$2"

    if ! command -v "$dlltool" &>/dev/null; then
        echo "error: $dlltool not found. Install binutils-mingw-w64 for x64 or x86." >&2
        return 1
    fi

    cat > "$out_dir/kernel32_ordinals.def" <<-'DEF'
LIBRARY kernel32.dll
EXPORTS
    ord_get_current_process_id @61 NONAME
DEF
    "$dlltool" -D kernel32.dll -d "$out_dir/kernel32_ordinals.def" \
        -l "$out_dir/libkernel32_ordinals.dll.a"
}

build_arch() {
    local arch="$1"
    local cc="$2"
    local windres="$3"
    local dlltool="$4"
    local out_dir="$BIN_DIR/$arch"

    if ! command -v "$cc" &>/dev/null; then
        echo "error: $cc not found. Install mingw-w64 compiler for $arch." >&2
        if [[ "$arch" == "x64" ]]; then
            echo "  apt install gcc-mingw-w64-x86-64" >&2
        else
            echo "  apt install gcc-mingw-w64-i686" >&2
        fi
        return 1
    fi

    mkdir -p "$out_dir"
    echo "Building fixtures for $arch with $cc"
    build_ordinal_import_lib "$dlltool" "$out_dir"

    while IFS= read -r -d '' src; do
        local name exe rc_src res_obj extra_obj extra_archive
        name="$(basename "$src" .c)"
        exe="$out_dir/${name}.exe"
        rc_src="${src%.c}.rc"
        extra_obj=""
        extra_archive=""

        # The ordinal import fixtures link the import library built above,
        # whose import lookup table entry is keyed by number (issue #21, and
        # the override guest's ordinal lane for issue #59). The archive goes
        # in by path, never `-l` beside a `-L`: the bin dir also holds the
        # fixture kernel32.dll (issue #17), which MinGW's implicit
        # `-lkernel32` would rather resolve than the system import library
        # the rest of the fixture's kernel32 imports come from.
        if [[ "$name" == "ordinal_imports" || "$name" == "override_provider" ]]; then
            extra_archive="$out_dir/libkernel32_ordinals.dll.a"
        fi

        if [[ -f "$rc_src" ]]; then
            res_obj="$out_dir/${name}.res.o"
            echo "  RC  [$arch] $name.rc -> $res_obj"
            "$windres" -I"$(dirname "$rc_src")" -o "$res_obj" "$rc_src"
            extra_obj="$res_obj"
        fi

        echo "  CC  [$arch] $name.c -> $exe"
        # shellcheck disable=SC2086
        "$cc" -o "$exe" "$src" $extra_obj -I"$SRC_DIR" -O1 -static -mconsole -lgdi32 -lcomdlg32 $extra_archive

        # The delay-import fixture needs a hand-built delay-import directory
        # after it links (issue #22): the GNU toolchain emits none, so the
        # patch script appends the .dly section and points the exe's data
        # directory at the descriptor table it builds there.
        if [[ "$name" == "delay_imports" ]]; then
            echo "  DLY [$arch] $name.exe"
            python3 "$SRC_DIR/loader/patch_delay_directory.py" "$exe"
        elif [[ "$name" == "stub_disposition" ]]; then
            # The same hand-built directory, naming one kernel32 export rine
            # leaves unimplemented, whose delay slot the loader binds with
            # the registry's fallback stub (issue #32).
            echo "  DLY [$arch] $name.exe"
            python3 "$SRC_DIR/loader/patch_delay_directory.py" "$exe" \
                --dlls kernel32.dll:broken_helper
        fi
    done < <(find "$SRC_DIR" -type f -name '*.c' -not -path "$SRC_DIR/shared_dll/*" -print0 | sort -z)
}

# The hand-built DLL fixtures (issue #20): checked-in binaries whose export
# tables carry forwarded exports GNU ld cannot emit. The guest reaches them
# beside the exe under the same names, per architecture.
install_hand_built_dlls() {
    local arch="$1"
    local out_dir="$BIN_DIR/$arch"
    local hand_dir="$SRC_DIR/hand_built_dlls/$arch"

    for dll in "$hand_dir"/*.dll; do
        echo "  DLL [$arch] $(basename "$dll") -> $out_dir/$(basename "$dll") (hand-built)"
        cp -f "$dll" "$out_dir/$(basename "$dll")"
    done
}

cd "$REPO_ROOT"

echo "==> Building host runtime and 32-bit helper"
"$SCRIPT_DIR/build-rine.sh"

if ! rustup target list --installed | grep -qx "$TARGET_32"; then
    echo "Installing missing Rust target: $TARGET_32"
    rustup target add "$TARGET_32"
fi

echo "==> Building 32-bit test runtime"
cargo build -p rine32 --target "$TARGET_32"

echo "==> Building Windows fixture binaries (x64 + x86)"
assert_unique_fixture_names
mkdir -p "$BIN_DIR"
build_arch x64 "$CC_X64" "$WINDRES_X64" "$DLLTOOL_X64"
build_arch x86 "$CC_X86" "$WINDRES_X86" "$DLLTOOL_X86"
build_shared_dll_arch x64 "$CC_X64" "$DLLTOOL_X64"
build_shared_dll_arch x86 "$CC_X86" "$DLLTOOL_X86"
install_hand_built_dlls x64
install_hand_built_dlls x86

echo "Integration prerequisites completed successfully."
echo "  fixtures: tests/fixtures/bin/{x64,x86}"
echo "  helper runtime: target/$TARGET_32/debug/rine32"
