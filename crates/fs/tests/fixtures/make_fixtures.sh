#!/bin/sh
# Rebuilds gpt-mixed.fdfx: a 96 MiB GPT disk partitioned by util-linux
# sfdisk, with file systems made by mkfs.vfat (FAT32 ESP), mkntfs (NTFS data
# and recovery) and mkfs.exfat. Only the table sectors and the first 64 plus
# last sector of each partition are kept. Linux only; image files only.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
truncate -s 96M disk.img
sfdisk -q disk.img <<'T'
label: gpt
label-id: 0A1B2C3D-0000-4000-8000-000000000001
start=2048, size=65536, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="EFI system partition", uuid=0A000001-0000-4000-8000-000000000001
start=67584, size=32768, type=E3C9E316-0B5C-4DB8-817D-F92DF00215AE, name="Microsoft reserved partition", uuid=0A000002-0000-4000-8000-000000000001
start=100352, size=40960, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name="Basic data partition", uuid=0A000003-0000-4000-8000-000000000001
start=141312, size=24576, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name="Basic data partition", uuid=0A000004-0000-4000-8000-000000000001
start=169984, size=20480, type=DE94BBA4-06D1-4D40-A16A-BFD50179D6AC, name="Recovery", uuid=0A000005-0000-4000-8000-000000000001, attrs="RequiredPartition GUID:63"
T
truncate -s 32M esp.fs && mkfs.vfat -F 32 -n FDESP -i 1234ABCD -S 512 esp.fs >/dev/null
truncate -s 20M ntfs.fs && mkntfs -q -F -Q -s 512 -c 4096 -L FDDATA ntfs.fs
truncate -s 12M exfat.fs && mkfs.exfat -L FDEXFAT exfat.fs >/dev/null
truncate -s 10M rec.fs && mkntfs -q -F -Q -s 512 -c 4096 -L Recovery rec.fs
for p in "esp.fs 2048" "ntfs.fs 100352" "exfat.fs 141312" "rec.fs 169984"; do
  set -- $p; dd if=$1 of=disk.img bs=512 seek=$2 conv=notrunc status=none
done
python3 - "$here/gpt-mixed.fdfx" <<'P'
import struct, sys
data = open("disk.img", "rb").read(); ss = 512
parts = [(2048, 65536), (67584, 32768), (100352, 40960), (141312, 24576), (169984, 20480)]
keep = set(range(0, 64)) | set(range(len(data) // ss - 64, len(data) // ss))
for s, n in parts:
    keep |= set(range(s, s + 64)); keep.add(s + n - 1)
recs = [(l, data[l*ss:(l+1)*ss]) for l in sorted(keep) if any(data[l*ss:(l+1)*ss])]
with open(sys.argv[1], "wb") as f:
    f.write(b"FDFX" + struct.pack("<IQII", 1, len(data), ss, len(recs)))
    for l, s in recs:
        f.write(struct.pack("<Q", l) + s)
P
