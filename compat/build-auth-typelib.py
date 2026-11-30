#!/usr/bin/env python3
"""Generate a standalone COM TypeLib with explicit return parameter directions for Wine.

Reads the official SdoLoginComServer.exe strictly read-only (never modifying any
official EXE or DLL) and emits SdoLoginComServer.tlb with PARAMFLAG_FIN | PARAMFLAG_FOUT
on ISdoLoginServer's four output parameters so Wine's oleaut32 marshaler returns
authentication tokens across 32-bit/64-bit COM boundaries (preventing Error 5003).
"""

from pathlib import Path
from uuid import UUID
import argparse
import struct
import pefile


EXPECTED_TYPELIB_GUID = "d7438f4f-fea3-444c-967f-7c70f4a2d975"
EXPECTED_INTERFACE_IID = "624f0ae9-323d-497f-89fe-43e6b29fc06f"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--exe",
        required=True,
        type=Path,
        help="Path to official SdoLoginComServer.exe on the host filesystem (read-only)",
    )
    parser.add_argument(
        "--output-dir",
        required=True,
        type=Path,
        help="Output directory corresponding to C:\\FF14Compat inside the Proton prefix",
    )
    args = parser.parse_args()

    source = args.exe.resolve()
    pe = pefile.PE(str(source))
    resources = [
        e for e in pe.DIRECTORY_ENTRY_RESOURCE.entries if str(e.name) == "TYPELIB"
    ]
    if len(resources) != 1:
        raise RuntimeError(f"Expected exactly 1 TYPELIB resource, found {len(resources)}")

    entry = resources[0].directory.entries[0].directory.entries[0].data.struct
    original = pe.get_data(entry.OffsetToData, entry.Size)
    data = bytearray(original)
    if data[:4] != b"MSFT":
        raise RuntimeError("Unexpected TypeLib magic (expected MSFT)")

    u32 = lambda o: struct.unpack_from("<I", data, o)[0]
    u16 = lambda o: struct.unpack_from("<H", data, o)[0]

    count = u32(0x20)
    directory = 0x54 + 4 * count + (4 if u32(0x14) & 0x100 else 0)
    segments = [(u32(directory + i * 16), u32(directory + i * 16 + 4)) for i in range(15)]
    if (u32(0x14) & 15) != 1:
        raise RuntimeError("Expected Win32 type library layout; inspect this version")

    guid_offset = segments[5][0] + u32(8)
    tlb_guid = str(UUID(bytes_le=bytes(data[guid_offset : guid_offset + 16])))
    if tlb_guid != EXPECTED_TYPELIB_GUID:
        raise RuntimeError(f"Unexpected TypeLib GUID: {tlb_guid}")

    def read_name(offset: int) -> str:
        p = segments[7][0] + offset
        return data[p + 12 : p + 12 + (u32(p + 8) & 255)].decode("ascii")

    changes = []
    for i in range(count):
        info = segments[0][0] + i * 100
        if read_name(u32(info + 0x34)) != "ISdoLoginServer":
            continue
        iid_offset = segments[5][0] + u32(info + 0x2C)
        iid = str(UUID(bytes_le=bytes(data[iid_offset : iid_offset + 16])))
        if iid != EXPECTED_INTERFACE_IID:
            raise RuntimeError(f"Unexpected ISdoLoginServer IID: {iid}")

        cursor = u32(info + 4) + 4
        for _ in range(u32(info + 24) & 65535):
            size, argc, slot = u16(cursor), u16(cursor + 20), u16(cursor + 12) // 4
            for arg in range(argc):
                p = cursor + size - 12 * argc + 12 * arg
                if (slot in (7, 8) and arg == 2) or slot == 9:
                    param_name = read_name(u32(p + 4))
                    expected_ok = (slot in (7, 8) and param_name == "bRet") or (
                        slot == 9 and param_name in ("token", "sndaID")
                    )
                    if u32(p + 8) != 0 or not expected_ok:
                        raise RuntimeError(
                            f"Official interface changed at slot={slot} arg={arg} ({param_name}); aborting"
                        )
                    struct.pack_into("<I", data, p + 8, 3)  # PARAMFLAG_FIN | PARAMFLAG_FOUT
                    changes.append((slot, arg, param_name, p + 8))
            cursor += size

    if len(changes) != 4 or sum(a != b for a, b in zip(original, data)) != 4:
        raise RuntimeError(f"Unexpected modification count: {changes}")

    dest = args.output_dir.resolve()
    dest.mkdir(parents=True, exist_ok=True)
    outputs = {
        "SdoLoginComServer.original.tlb": original,
        "SdoLoginComServer.tlb": bytes(data),
    }
    for filename, contents in outputs.items():
        path = dest / filename
        if path.exists() and path.read_bytes() != contents:
            raise SystemExit(
                f"Existing different output found; back up before overwriting: {path}"
            )
    for filename, contents in outputs.items():
        (dest / filename).write_bytes(contents)

    print(f"Generated compatibility TypeLib ({len(data)} bytes); updated parameters: {changes}")


if __name__ == "__main__":
    main()
