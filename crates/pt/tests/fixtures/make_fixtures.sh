#!/bin/sh
# Rebuilds the fixtures with util-linux sfdisk. Linux only; writes image
# files in a temporary folder, never a device.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
truncate -s 64M gpt512.img
sfdisk -q gpt512.img <<'T'
label: gpt
label-id: 6F1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D
start=2048, size=32768, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="EFI system partition", uuid=11111111-2222-4333-8444-555555555555
start=34816, size=32768, type=E3C9E316-0B5C-4DB8-817D-F92DF00215AE, name="Microsoft reserved partition", uuid=21111111-2222-4333-8444-555555555555
start=67584, size=40960, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name="Basic data partition", uuid=31111111-2222-4333-8444-555555555555
start=108544, type=DE94BBA4-06D1-4D40-A16A-BFD50179D6AC, name="Recovery", uuid=41111111-2222-4333-8444-555555555555, attrs="RequiredPartition GUID:63"
T
truncate -s 128M mbr.img
sfdisk -q mbr.img <<'T'
label: dos
label-id: 0x1234abcd
start=2048, size=65536, type=7, bootable
start=67584, size=40960, type=c
start=108544, type=f
start=110592, size=40960, type=7
start=153600, size=20480, type=c
start=176128, type=83
T
python3 "$here/sparse.py" gpt512.img 512 "$here/gpt512.fdfx"
python3 "$here/sparse.py" mbr.img 512 "$here/mbr.fdfx"
