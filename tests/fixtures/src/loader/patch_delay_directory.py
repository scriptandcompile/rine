#!/usr/bin/env python3
"""Append the delay_imports fixture's delay-import directory (issue #22).

The GNU toolchain has no delay-import support: no link flag emits a delay
directory, and ld leaves the exe's IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT data
directory zero. This script appends one section, .dly, to the linked exe:
it holds two delay-import descriptors naming kernel32.dll and delay_lib.dll,
the lookup tables those thunks read, the function-pointer slots rine fills
at load time, and the strings. The fields carry real RVAs, which only this
script knows once the link placed the new section. The script then points
the data directory at the descriptor table, so rine parses the directory
the loader pre-resolves at load time.

The descriptors use the legacy delay-import encoding: the attributes field
of each names its DLL string, and the RvaBased flag stays clear. Name
strings land 8-byte aligned, so an attributes RVA cannot accidentally read
as that flag, and lookup thunks land 4-byte aligned so their flag bits stay
clear too.

Run after the fixture exe links; scripts/build-integration-prereqs.sh does
that for both arches. The guest reads the directory from the image at the
data directory's RVA, so it needs no symbol from here.

A fixture may name its own delay DLLs and imports instead of the built-in
pair: `--dlls kernel32.dll:broken_helper` builds one descriptor whose
lookup table names one import. Imports are names only in the custom form,
one `dll:import` chunk per delay thunk, and each DLL's thunks land in the
order given.

    python3 patch_delay_directory.py <exe> [--dlls dll:import[,dll:import...]]
"""

import struct
import sys

DESCRIPTOR_BYTES = 7 * 4  # seven little-endian DWORDs, per the legacy encoding
DELAY_IMPORT_DIR = 13     # IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT
SECTION_HEADER_BYTES = 40

ORDINAL_FLAG = 0x8000_0000

# GetCurrentProcessId's number in the import lookup table, keyed by the high
# bit: the same 61 rine's kernel32 plugin declares with #[ordinal(61)].
GET_CURRENT_PROCESS_ID = 61

# The delay DLLs, in the order the guest reads them: name, import names, and
# by-ordinal imports. delay_lib.dll ships beside the exe but no rine plugin
# implements it, which is what the loader stubs resolution for.
DLLS = [
    ("kernel32.dll", ["GetCurrentProcessId"], [GET_CURRENT_PROCESS_ID]),
    ("delay_lib.dll", ["delay_answer"], []),
]


def dlls_from_spec(spec: str):
    """Parse a `--dlls` spec: `dll:import` chunks, comma-separated, grouped
    per DLL in the order the chunks appear."""
    grouped = {}
    order = []
    for chunk in spec.split(","):
        dll_name, sep, imported = chunk.partition(":")
        if not sep or not imported:
            raise SystemExit(f"--dlls chunk {chunk!r} is not a dll:import pair")
        if dll_name not in grouped:
            grouped[dll_name] = []
            order.append(dll_name)
        grouped[dll_name].append(imported)
    return [(name, grouped[name], []) for name in order]


def u32(value: int) -> bytes:
    return struct.pack("<I", value)


def round_up(value: int, align: int) -> int:
    return ((value + align - 1) // align) * align


def build_table(section_rva: int, slot_bytes: int):
    """Lay the descriptors, ILTs, hint/name records, IAT slots, HMODULE
    slots, and strings out inside the section, returning the section bytes
    and the descriptor table's size."""

    def thunk_count(dll):
        _name, names, ordinals = dll
        return len(names) + len(ordinals)

    # Assign each chunk an 8-aligned offset, recording sizes first: the
    # layout depends only on the import sets.
    n_dlls = len(DLLS)
    table_size = DESCRIPTOR_BYTES * (n_dlls + 1)
    chunks = []
    cursor = table_size
    for dll in DLLS:
        count = thunk_count(dll)
        ilt_len = 4 * (count + 1)
        hn_len = sum(2 + len(name) + 1 for _n, names, _o in [dll] for name in names)
        iat_len = slot_bytes * count
        hmod_len = 4
        name_len = len(dll[0]) + 1

        ilt_at = cursor
        hn_at = ilt_at + ilt_len
        name_at = round_up(hn_at + hn_len, 8)
        iat_at = round_up(name_at + name_len, 8)
        hmod_at = iat_at + iat_len
        cursor = round_up(hmod_at + hmod_len, 8)
        chunks.append((ilt_at, hn_at, name_at, iat_at, hmod_at))
    section_len = cursor

    image = bytearray(section_len)

    def put(offset: int, blob: bytes) -> None:
        image[offset:offset + len(blob)] = blob

    for index, (dll, (ilt_at, hn_at, name_at, iat_at, hmod_at)) in enumerate(zip(DLLS, chunks)):
        dll_name, names, ordinals = dll
        descriptor_at = DESCRIPTOR_BYTES * index

        thunk_at = ilt_at
        hn_cursor = hn_at
        for name in names:
            put(thunk_at, u32(section_rva + hn_cursor))
            put(hn_cursor, struct.pack("<H", 0) + name.encode("ascii") + b"\0")
            hn_cursor += 2 + len(name) + 1
            thunk_at += 4
        for ordinal in ordinals:
            put(thunk_at, u32(ORDINAL_FLAG | ordinal))
            thunk_at += 4
        put(thunk_at, u32(0))  # null-terminated lookup table

        # The IAT slots and the HMODULE slot arrive zero: the loader fills
        # every slot before the entry point runs, and rine never reads the
        # HMODULE slot.
        assert iat_at % 8 == 0 and name_at % 8 == 0

        put(name_at, dll_name.encode("ascii") + b"\0")
        put(descriptor_at + 0, u32(section_rva + name_at))  # attributes: the DLL name
        put(descriptor_at + 4, u32(section_rva + ilt_at))
        put(descriptor_at + 8, u32(section_rva + iat_at))
        put(descriptor_at + 12, u32(section_rva + hmod_at))

    return bytes(image), table_size


def patch(exe_path: str) -> None:
    with open(exe_path, "rb") as handle:
        data = bytearray(handle.read())

    pe_off = struct.unpack_from("<I", data, 0x3C)[0]
    assert data[pe_off:pe_off + 4] == b"PE\0\0", "not a PE image"
    n_sections = struct.unpack_from("<H", data, pe_off + 6)[0]
    size_of_optional = struct.unpack_from("<H", data, pe_off + 20)[0]
    optional_off = pe_off + 24
    sections_off = optional_off + size_of_optional

    magic = struct.unpack_from("<H", data, optional_off)[0]
    if magic == 0x20B:
        data_dirs_off = optional_off + 112
        slot_bytes = 8
    elif magic == 0x10B:
        data_dirs_off = optional_off + 96
        slot_bytes = 4
    else:
        raise ValueError(f"unexpected optional header magic {magic:#x}")

    dir_at = data_dirs_off + DELAY_IMPORT_DIR * 8
    assert struct.unpack_from("<II", data, dir_at) == (0, 0), "delay directory already set"

    section_alignment = struct.unpack_from("<I", data, optional_off + 32)[0]
    file_alignment = struct.unpack_from("<I", data, optional_off + 36)[0]
    size_of_headers = struct.unpack_from("<I", data, optional_off + 60)[0]
    size_of_image_off = optional_off + 56

    # The new section header lands in the linker's header padding after the
    # last entry, so no raw data shifts: the existing pointers stay put.
    new_header_at = sections_off + SECTION_HEADER_BYTES * n_sections
    assert new_header_at + SECTION_HEADER_BYTES <= pe_off + size_of_headers, (
        "no header padding for a new section header"
    )

    last_rva, last_span, last_raw_end = 0, 0, 0
    for index in range(n_sections):
        off = sections_off + SECTION_HEADER_BYTES * index
        virtual_size = struct.unpack_from("<I", data, off + 8)[0]
        virtual_address = struct.unpack_from("<I", data, off + 12)[0]
        raw_size = struct.unpack_from("<I", data, off + 16)[0]
        raw_offset = struct.unpack_from("<I", data, off + 20)[0]
        span = round_up(max(virtual_size, raw_size), section_alignment)
        if virtual_address + span > last_rva + last_span:
            last_rva, last_span = virtual_address, span
        last_raw_end = max(last_raw_end, raw_offset + round_up(raw_size, file_alignment))

    section_rva = last_rva + last_span
    raw_offset = max(round_up(len(data), file_alignment), last_raw_end)

    image_table, table_size = build_table(section_rva, slot_bytes)
    raw_size = round_up(len(image_table), file_alignment)

    # IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ: the guest reads
    # the tables, and the loader writes the slots before protections land.
    header = (
        b".dly\0\0\0\0"
        + u32(len(image_table))
        + u32(section_rva)
        + u32(raw_size)
        + u32(raw_offset)
        + b"\0" * (4 + 4 + 2 + 2)  # no relocations or line numbers
        + struct.pack("<I", 0x0000_0040 | 0x4000_0000)
    )
    assert len(header) == SECTION_HEADER_BYTES
    data[new_header_at:new_header_at + SECTION_HEADER_BYTES] = header

    struct.pack_into("<H", data, pe_off + 6, n_sections + 1)
    image_end = section_rva + round_up(len(image_table), section_alignment)
    struct.pack_into(
        "<I", data, size_of_image_off,
        max(struct.unpack_from("<I", data, size_of_image_off)[0], image_end),
    )
    struct.pack_into("<II", data, dir_at, section_rva, table_size)

    data += b"\0" * (raw_offset - len(data))
    data += image_table
    data += b"\0" * (raw_offset + raw_size - len(data))

    with open(exe_path, "wb") as handle:
        handle.write(data)

    print(f"delay directory: rva {section_rva:#x}, size {table_size:#x}, raw {raw_offset:#x}")


if __name__ == "__main__":
    args = sys.argv[1:]
    spec = None
    if "--dlls" in args:
        index = args.index("--dlls")
        if index + 1 >= len(args):
            raise SystemExit(__doc__)
        spec = args[index + 1]
        del args[index : index + 2]
    if len(args) != 1:
        raise SystemExit(__doc__)
    if spec is not None:
        DLLS[:] = dlls_from_spec(spec)
    patch(args[0])
