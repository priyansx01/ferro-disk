# Partition-table fixtures

Real tables written by util-linux `sfdisk` 2.39 (not by Ferrodisk), packed
with `sparse.py` so only non-zero sectors are stored. `make_fixtures.sh`
rebuilds them on Linux.

| File | Disk | Layout |
| --- | --- | --- |
| `gpt512.fdfx` | 64 MiB, 512-byte sectors | ESP 16 MiB, MSR 16 MiB, basic data 20 MiB, recovery to end (required + no-drive-letter attributes) |
| `mbr.fdfx` | 128 MiB, 512-byte sectors | NTFS (active), FAT32, extended with NTFS, FAT32 and Linux logicals |
