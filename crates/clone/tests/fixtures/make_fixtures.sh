#!/bin/sh
# Rebuilds fat32.fdfx: a fresh 34 MB FAT32 volume made by mkfs.vfat; and
# ntfs-files.fdfx: an 8 MiB NTFS volume made by mkntfs (4 KiB
# clusters) with two files copied in by ntfscp. ntfsinfo's count of free
# clusters is written next to it in ntfs-files.free. Linux only; image files
# only.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
truncate -s 8M v.img
mkntfs -q -F -Q -s 512 -c 4096 -L FDCLONE v.img 2>/dev/null
python3 -c "import random; r=random.Random(5); open('a.bin','wb').write(bytes(r.randrange(256) for _ in range(40000))); open('b.bin','wb').write(bytes(r.randrange(256) for _ in range(12000)))"
ntfscp -q v.img a.bin a.bin
ntfscp -q v.img b.bin b.bin
ntfsinfo -m v.img | sed -n 's/.*Free Clusters: \([0-9]*\).*/\1/p' > "$here/ntfs-files.free"
mkfs.vfat -C f.img 34000 -F 32 -n FDFAT -S 512 >/dev/null
for pair in "v.img ntfs-files.fdfx" "f.img fat32.fdfx"; do
set -- $pair
python3 - "$1" "$here/$2" <<'P'
import struct, sys
data = open(sys.argv[1], "rb").read(); ss = 512
recs = [(l, data[l*ss:(l+1)*ss]) for l in range(len(data)//ss) if any(data[l*ss:(l+1)*ss])]
with open(sys.argv[2], "wb") as f:
    f.write(b"FDFX" + struct.pack("<IQII", 1, len(data), ss, len(recs)))
    for l, s in recs:
        f.write(struct.pack("<Q", l) + s)
P
done
