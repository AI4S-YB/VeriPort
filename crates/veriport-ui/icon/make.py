#!/usr/bin/env python3
"""Draw the application icon: the logo of the sidebar (LOGO in src/sidebar.rs) on a dark tile.

    python3 crates/veriport-ui/icon/make.py

Writes VeriPort.icns (macOS) and VeriPort.ico (Windows) next to this file. Both are committed, so building
VeriPort does not need this script. It uses only the standard library.
"""
import pathlib
import re
import struct
import zlib

HERE = pathlib.Path(__file__).resolve().parent
TILE = (0x18, 0x21, 0x2B)
INK = {"o": (0xE8, 0x74, 0x3B), "m": (0x9A, 0xA4, 0xAF)}

source = (HERE.parent / "src/sidebar.rs").read_text(encoding="utf-8")
LOGO = re.findall(r'"([.om]+)"', re.search(r"const LOGO.*?\];", source, re.S).group(0))
assert len(LOGO) == 12 and all(len(row) == 12 for row in LOGO)


def draw(size, tile, power, drop):
    """RGBA rows of a size x size picture.

    tile: side of the dark tile as a share of the picture; power: how square its corners are;
    drop: how many cells the logo is moved down, because its bottom rows are empty.
    """
    fine = max(2, min(8, 512 // size))
    half = size * tile / 2
    cell = size * tile / 16  # the logo is 12 cells wide, with a margin of 2 on each side
    left, top = size / 2 - 6 * cell, size / 2 - (6 - drop) * cell
    steps = [(index + 0.5) / fine for index in range(fine)]
    rows = []
    for y in range(size):
        row = bytearray()
        for x in range(size):
            red = green = blue = hits = 0
            for dy in steps:
                v = abs(y + dy - size / 2) / half
                line = (y + dy - top) / cell
                for dx in steps:
                    u = abs(x + dx - size / 2) / half
                    if u > 1 or v > 1 or u**power + v**power > 1:
                        continue
                    column = (x + dx - left) / cell
                    inside = 0 <= line < 12 and 0 <= column < 12
                    color = INK.get(LOGO[int(line)][int(column)], TILE) if inside else TILE
                    red, green, blue, hits = red + color[0], green + color[1], blue + color[2], hits + 1
            if hits:
                row += bytes((round(red / hits), round(green / hits), round(blue / hits), round(255 * hits / fine**2)))
            else:
                row += bytes(4)
        rows.append(bytes(row))
    return rows


def png(rows):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    size = len(rows)
    pixels = zlib.compress(b"".join(b"\0" + row for row in rows), 9)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)) + chunk(b"IDAT", pixels) + chunk(b"IEND", b"")


def bitmap(rows):
    """The bitmap form of an .ico entry: BGRA from the bottom up, then an empty mask."""
    size = len(rows)
    body = bytearray()
    for row in reversed(rows):
        for at in range(0, len(row), 4):
            body += bytes((row[at + 2], row[at + 1], row[at], row[at + 3]))
    mask = bytes((size + 31) // 32 * 4 * size)
    return struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, len(body) + len(mask), 0, 0, 0, 0) + bytes(body) + mask


# macOS: Apple's grid puts a tile of 824 points in a picture of 1024.
pictures = {size: png(draw(size, 824 / 1024, 5, 0.5)) for size in (16, 32, 64, 128, 256, 512, 1024)}
kinds = [(b"icp4", 16), (b"icp5", 32), (b"ic11", 32), (b"ic12", 64), (b"ic07", 128), (b"ic13", 256), (b"ic08", 256), (b"ic14", 512), (b"ic09", 512), (b"ic10", 1024)]
body = b"".join(kind + struct.pack(">I", len(pictures[size]) + 8) + pictures[size] for kind, size in kinds)
(HERE / "VeriPort.icns").write_bytes(b"icns" + struct.pack(">I", len(body) + 8) + body)

# Windows: the tile fills the picture, and every cell is a whole number of pixels.
entries = []
for size in (16, 32, 48, 64, 256):
    rows = draw(size, 1, 7, 0)
    entries.append((size, png(rows) if size == 256 else bitmap(rows)))
offset = 6 + 16 * len(entries)
index = struct.pack("<HHH", 0, 1, len(entries))
for size, data in entries:
    index += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
    offset += len(data)
(HERE / "VeriPort.ico").write_bytes(index + b"".join(data for _, data in entries))
