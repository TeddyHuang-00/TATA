#!/usr/bin/env python3
"""Packs PNGs into a macOS .icns with PNG entries only.

    icns.py OUT.icns DIR    (DIR holds icon_<size>.png for 16 32 64 128 256 512 1024)

png2icns stores the large sizes as JPEG 2000, which current macOS draws as a
black tile; PNG entries are what Apple's iconutil writes.
"""
import struct
import sys
from pathlib import Path

# Entry type -> pixel size (the @2x types reuse the next size up).
TYPES = [
    ("icp4", 16), ("icp5", 32), ("ic07", 128), ("ic08", 256), ("ic09", 512),
    ("ic11", 32), ("ic12", 64), ("ic13", 256), ("ic14", 512), ("ic10", 1024),
]

out, src = Path(sys.argv[1]), Path(sys.argv[2])
body = b""
for kind, size in TYPES:
    png = (src / f"icon_{size}.png").read_bytes()
    body += kind.encode() + struct.pack(">I", len(png) + 8) + png
out.write_bytes(b"icns" + struct.pack(">I", len(body) + 8) + body)
