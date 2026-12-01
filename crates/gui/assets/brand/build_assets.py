"""Turns the PNGs that Chrome renders from the SVGs into the files the code
embeds: raw RGBA for the tray and the window, and an ICO for Windows.
Standard library only. Usage: python3 build_assets.py <folder with the PNGs>.
See README.md in this folder for the whole procedure."""
import struct
import sys
import zlib
from pathlib import Path


def read_png(path):
    """Decodes an 8-bit RGBA, non-interlaced PNG (what Chrome writes)."""
    data = Path(path).read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n", path
    pos, idat = 8, b""
    while pos < len(data):
        length, kind = struct.unpack(">I4s", data[pos:pos + 8])
        body = data[pos + 8:pos + 8 + length]
        if kind == b"IHDR":
            width, height, depth, color, _, _, interlace = struct.unpack(">IIBBBBB", body)
            assert (depth, color, interlace) == (8, 6, 0), f"{path}: not 8-bit RGBA"
        elif kind == b"IDAT":
            idat += body
        pos += 12 + length
    raw, stride, out, prev = zlib.decompress(idat), width * 4, bytearray(), bytearray(width * 4)
    for y in range(height):
        kind = raw[y * (stride + 1)]
        line = bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            a = line[i - 4] if i >= 4 else 0
            b = prev[i]
            c = prev[i - 4] if i >= 4 else 0
            if kind == 1:
                line[i] = (line[i] + a) & 255
            elif kind == 2:
                line[i] = (line[i] + b) & 255
            elif kind == 3:
                line[i] = (line[i] + (a + b) // 2) & 255
            elif kind == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        out += line
        prev = line
    return width, height, bytes(out)


def with_rim(width, rgba):
    """White shape with a one-pixel dark rim, so it shows on a light and on a
    dark bar. macOS reads only the alpha of a template image."""
    out = bytearray(rgba)
    alpha = lambda x, y: rgba[(y * width + x) * 4 + 3] if 0 <= x < width and 0 <= y < width else 0
    for y in range(width):
        for x in range(width):
            i = (y * width + x) * 4
            if rgba[i + 3] >= 128:
                continue
            near = max(alpha(x + dx, y + dy) for dx in (-1, 0, 1) for dy in (-1, 0, 1))
            if near >= 128:
                out[i:i + 4] = bytes((0, 0, 0, 160))
    return bytes(out)


def write_ico(path, pngs):
    """An ICO that holds PNG images (Windows Vista and later read them)."""
    head = struct.pack("<HHH", 0, 1, len(pngs))
    offset, entries, blobs = 6 + 16 * len(pngs), b"", b""
    for size, blob in pngs:
        side = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(blob), offset)
        offset += len(blob)
        blobs += blob
    Path(path).write_bytes(head + entries + blobs)


src, here = Path(sys.argv[1]), Path(__file__).parent
width, _, tray = read_png(src / "mark-white-32.png")
(here / "tray-32.rgba").write_bytes(tray)
(here / "tray-32-rim.rgba").write_bytes(with_rim(width, tray))
(here / "app-256.rgba").write_bytes(read_png(src / "app-icon-256.png")[2])
write_ico(here / "marsa.ico", [(s, (src / f"app-icon-{s}.png").read_bytes()) for s in (16, 32, 48, 256)])
