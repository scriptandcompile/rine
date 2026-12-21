#!/usr/bin/env python3
"""Build the checked-in dll_forward.dll fixtures (issue #20).

GNU ld cannot emit an export table whose function entries point inside the
export directory's own range, which is where PE keeps a forwarder string.
These DLLs are hand-built so rine's GetProcAddress has forwarded exports to
follow. The table forwards by name into a MinGW-built DLL, into an
implemented DLL plugin, and through another forwarder in the same table.
Two forwards cannot complete: one names a module rine can neither map nor
implement, and one names itself to loop the chain.

The images are metadata only: no entry point, no code, no imports. A guest
maps them with DONT_RESOLVE_DLL_REFERENCES and reads their export table, so
nothing in them ever runs. They are otherwise ordinary PE DLLs: one read-
only section carries the whole export directory, its tables, and its strings.

Run `python3 gen_dll_forward.py` in this directory after changing the export
set to rewrite both architecture-specific DLLs; the committed binaries are
what the fixture build copies beside the guest exes.
"""

import struct
from pathlib import Path

# One page of image: headers at the base, then the whole export directory
# lands at RVA 0x1000, exactly as a section would.
SIZE_OF_HEADERS = 0x200
SECTION_RVA = 0x1000
SECTION_FILE_OFFSET = 0x200
SIZE_OF_IMAGE = 0x2000
EXPORT_RVA = 0x1000

# The forwarder strings live inside the export directory's own range: the
# directory size spans the tables and strings below it, which is how a PE
# export reader tells a forwarder from a function RVA.
EXPORT_SIZE = 0x200

# The export set: every name forwards somewhere. The module names are the
# fixture DLLs beside the exe, the plugin names rine implements, or a name
# rine can neither map nor implement.
EXPORTS = [
    ("ForwardAdd", "dll_add!dll_add"),
    ("ForwardChain", "dll_forward!ForwardAdd"),
    ("ForwardKernel", "kernel32!GetCurrentProcessId"),
    ("ForwardBroken", "no_such_dll!Missing"),
    ("ForwardLoop", "dll_forward!ForwardLoop"),
    # The issue #59 override lane forwards into an export a dynamic provider
    # overrides: the chain lands on the override at the real module.
    ("ForwardVersion", "kernel32!GetVersion"),
]

DLL_NAME = "dll_forward.dll"


def build_section() -> bytearray:
    """The section image at RVA `SECTION_RVA`, laid out through an
    address-space model: every table and string is written at its RVA."""
    count = len(EXPORTS)
    directory_rva = EXPORT_RVA
    functions_rva = directory_rva + 0x28
    names_rva = functions_rva + 4 * count
    ordinals_rva = names_rva + 4 * count
    strings_rva = ordinals_rva + 2 * count

    # Assign an RVA to every string and name the tables reference.
    strings = {}
    cursor = strings_rva
    for _, forwarder in EXPORTS:
        strings[forwarder] = cursor
        cursor += len(forwarder) + 1
    export_names = {}
    for name, _ in EXPORTS:
        export_names[name] = cursor
        cursor += len(name) + 1
    strings[DLL_NAME] = cursor
    cursor += len(DLL_NAME) + 1
    section_size = cursor - EXPORT_RVA

    section = bytearray(EXPORT_SIZE)
    if section_size > len(section):
        raise ValueError("the export table outgrew its section")

    def put(rva: int, blob: bytes) -> None:
        start = rva - EXPORT_RVA
        section[start : start + len(blob)] = blob

    directory = struct.pack(
        "<10I",
        0,  # Characteristics
        0,  # TimeDateStamp
        0,  # MajorVersion + MinorVersion
        strings[DLL_NAME],  # Name
        1,  # OrdinalBase
        count,  # NumberOfFunctions
        count,  # NumberOfNames
        functions_rva,  # AddressOfFunctions
        names_rva,  # AddressOfNames
        ordinals_rva,  # AddressOfNameOrdinals
    )
    put(directory_rva, directory)
    for which, (_, forwarder) in enumerate(EXPORTS):
        put(functions_rva + 4 * which, struct.pack("<I", strings[forwarder]))
    for which, (name, _) in enumerate(EXPORTS):
        put(names_rva + 4 * which, struct.pack("<I", export_names[name]))
        put(ordinals_rva + 2 * which, struct.pack("<H", which))
    for text in strings:
        put(strings[text], text.encode("ascii") + b"\0")
    for name in export_names:
        put(export_names[name], name.encode("ascii") + b"\0")

    return section


def build_headers(image_base: int, machine: int, pe32: bool) -> bytearray:
    """The file's headers: DOS stub, COFF header, optional header, and one
    section entry, sized to `SIZE_OF_HEADERS`."""
    e_lfanew = 0x40
    headers = bytearray(SIZE_OF_HEADERS)
    headers[0:2] = b"MZ"
    headers[0x3C : 0x40] = struct.pack("<I", e_lfanew)

    headers[e_lfanew : e_lfanew + 4] = b"PE\0\0"

    coff = bytearray(20)
    coff[0:2] = struct.pack("<H", machine)
    coff[2:4] = struct.pack("<H", 1)  # NumberOfSections
    # Characteristics: an executable image that is a DLL.
    coff[18:20] = struct.pack("<H", 0x0002 | 0x2000)
    headers[e_lfanew + 4 : e_lfanew + 24] = coff

    directories = struct.pack("<2I", EXPORT_RVA, EXPORT_SIZE) + b"\0" * (8 * 15)

    optional_at = e_lfanew + 24
    # The field offsets follow `IMAGE_OPTIONAL_HEADER32/64`: the data
    # directories start at 96 (PE32) and 112 (PE32+), which is the offset
    # rine's export reader counts on. AddressOfEntryPoint and Checksum
    # stay zero.
    if pe32:
        optional_size = 0xE0
        optional = bytearray(optional_size)
        optional[0x00:0x02] = struct.pack("<H", 0x10B)  # Magic: PE32
        optional[0x04:0x08] = struct.pack("<I", 0x200)  # SizeOfCode
        optional[0x14:0x18] = struct.pack("<I", SECTION_RVA)  # BaseOfCode
        optional[0x18:0x1C] = struct.pack("<I", SECTION_RVA)  # BaseOfData
        optional[0x1C:0x20] = struct.pack("<I", image_base)  # ImageBase
        optional[0x20:0x24] = struct.pack("<I", 0x1000)  # SectionAlignment
        optional[0x24:0x28] = struct.pack("<I", 0x200)  # FileAlignment
        optional[0x28:0x2A] = struct.pack("<H", 4)  # MajorOperatingSystemVersion
        optional[0x38:0x3C] = struct.pack("<I", SIZE_OF_IMAGE)
        optional[0x3C:0x40] = struct.pack("<I", SIZE_OF_HEADERS)
        optional[0x44:0x46] = struct.pack("<H", 3)  # Subsystem: character
        optional[0x46:0x48] = struct.pack("<H", 0x100)  # DllCharacteristics: NX
        optional[0x48:0x58] = struct.pack("<4I", 0x10000, 0x1000, 0x10000, 0x1000)
        optional[0x5C:0x60] = struct.pack("<I", 16)  # NumberOfRvaAndSizes
        optional[0x60 : 0x60 + len(directories)] = directories
    else:
        optional_size = 0xF0
        optional = bytearray(optional_size)
        optional[0x00:0x02] = struct.pack("<H", 0x20B)  # Magic: PE32+
        optional[0x04:0x08] = struct.pack("<I", 0x200)  # SizeOfCode
        optional[0x14:0x18] = struct.pack("<I", SECTION_RVA)  # BaseOfCode
        optional[0x18:0x20] = struct.pack("<Q", image_base)  # ImageBase
        optional[0x20:0x24] = struct.pack("<I", 0x1000)  # SectionAlignment
        optional[0x24:0x28] = struct.pack("<I", 0x200)  # FileAlignment
        optional[0x28:0x2A] = struct.pack("<H", 4)  # MajorOperatingSystemVersion
        optional[0x38:0x3C] = struct.pack("<I", SIZE_OF_IMAGE)
        optional[0x3C:0x40] = struct.pack("<I", SIZE_OF_HEADERS)
        optional[0x44:0x46] = struct.pack("<H", 3)  # Subsystem: character
        optional[0x46:0x48] = struct.pack("<H", 0x100)  # DllCharacteristics: NX
        optional[0x48:0x68] = struct.pack(
            "<4Q", 0x20000, 0x1000, 0x20000, 0x1000
        )  # stack/heap reserve and commit
        optional[0x6C:0x70] = struct.pack("<I", 16)  # NumberOfRvaAndSizes
        optional[0x70 : 0x70 + len(directories)] = directories

    # COFF header field: the optional header's size follows NumberOfSymbols.
    headers[e_lfanew + 20 : e_lfanew + 22] = struct.pack("<H", optional_size)
    headers[optional_at : optional_at + optional_size] = optional

    # The section table follows the optional header: one read-only section
    # carrying the export directory, its tables, and its strings.
    section_at = optional_at + optional_size
    entry = bytearray(40)
    entry[0:6] = b".rdata"
    entry[8:12] = struct.pack("<I", 0x140)  # VirtualSize: the tables' span
    entry[12:16] = struct.pack("<I", SECTION_RVA)  # VirtualAddress
    entry[16:20] = struct.pack("<I", SECTION_FILE_OFFSET)  # PointerToRawData
    entry[20:24] = struct.pack("<I", 0x200)  # SizeOfRawData
    # IMAGE_SCN_MEM_READ | IMAGE_SCN_CNT_INITIALIZED_DATA
    entry[36:40] = struct.pack("<I", 0x40000040)
    headers[section_at : section_at + 40] = entry

    return headers


def build(image_base: int, machine: int, pe32: bool) -> bytes:
    headers = build_headers(image_base, machine, pe32)
    section = build_section()
    return bytes(headers) + bytes(section)


def main() -> None:
    here = Path(__file__).parent
    outs = {
        "x64": build(0x1F0000000, 0x8664, pe32=False),  # AMD64, PE32+
        "x86": build(0x12000000, 0x14C, pe32=True),  # i386, PE32
    }
    for arch, blob in outs.items():
        out = here / arch / "dll_forward.dll"
        out.parent.mkdir(exist_ok=True)
        out.write_bytes(blob)
        print(f"wrote {out.relative_to(here)} ({len(blob)} bytes)")


if __name__ == "__main__":
    main()
