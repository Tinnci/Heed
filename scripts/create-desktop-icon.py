#!/usr/bin/env python3
"""Generate the simple Heed app icon without external image dependencies."""

import struct
import zlib
from pathlib import Path

SIZE = 512
OUT = Path(__file__).resolve().parent.parent / "desktop/src-tauri/icons/icon.png"


def chunk(kind: bytes, payload: bytes) -> bytes:
    return (
        struct.pack(">I", len(payload))
        + kind
        + payload
        + struct.pack(">I", zlib.crc32(kind + payload) & 0xFFFFFFFF)
    )


def pixel(x: int, y: int) -> bytes:
    radius = 88
    near_x = max(radius - x, 0, x - (SIZE - radius - 1))
    near_y = max(radius - y, 0, y - (SIZE - radius - 1))
    if near_x * near_x + near_y * near_y > radius * radius:
        return bytes((0, 0, 0, 0))
    letter = ((125 <= x <= 182 or 330 <= x <= 387) and 110 <= y <= 402) or (
        155 <= x <= 357 and 228 <= y <= 285
    )
    return bytes((255, 255, 250, 255)) if letter else bytes((35, 92, 74, 255))


def main() -> None:
    raw = b"".join(b"\0" + b"".join(pixel(x, y) for x in range(SIZE)) for y in range(SIZE))
    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(raw, 9))
    png += chunk(b"IEND", b"")
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_bytes(png)


if __name__ == "__main__":
    main()
