#!/usr/bin/env python3
"""Pack a disk image into a sparse fixture: only non-zero sectors are kept.

Format (little-endian): b"FDFX", u32 version=1, u64 image size, u32 sector
size, u32 count, then `count` records of (u64 lba, sector bytes).

Usage: sparse.py IMAGE SECTOR OUT
"""
import struct
import sys

img, sector, out = sys.argv[1], int(sys.argv[2]), sys.argv[3]
recs = []
with open(img, "rb") as f:
    data = f.read()
for lba in range(len(data) // sector):
    s = data[lba * sector:(lba + 1) * sector]
    if any(s):
        recs.append((lba, s))
with open(out, "wb") as f:
    f.write(b"FDFX" + struct.pack("<IQII", 1, len(data), sector, len(recs)))
    for lba, s in recs:
        f.write(struct.pack("<Q", lba) + s)
print(f"{out}: {len(recs)} sectors")
