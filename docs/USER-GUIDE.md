# Ferrodisk user guide

Ferrodisk manages disks and partitions on Windows 10 and 11. This guide covers what works today. Ferrodisk is still in development: **don't use it on a disk whose data you can't afford to lose**.

## How changes happen

1. Every change you ask for goes into the **pending queue** first. Nothing is written yet.
2. Each queued change is simulated on a copy of the disk's layout. Ferrodisk refuses a change that would overlap a partition, leave the 1 MiB alignment, or break an MBR or GPT rule, and tells you why.
3. **Apply** reads the disk again. If anything changed since you planned, it stops and asks you to review the plan.
4. While Apply runs, a journal records every step. If the PC loses power or Ferrodisk is killed during a data move, the next start carries on from the last finished piece and checks every byte with BLAKE3.

Debug builds, and any build without the `physical-writes` feature, can only write to virtual disks in a `ferrodisk-harness` folder. A release build writes to a real disk only after you type that disk's model name. It never writes to the disk Windows is running from, except through the PreOS agent.

## What works

| Area | What you can do | Where it has been checked |
| --- | --- | --- |
| View | Disks, partitions, file systems, letters, used space, BitLocker/dynamic/Storage Spaces/USB/RAID flags | Images and a Windows CI runner |
| Simple changes | Create, delete, format, label, letter, NTFS shrink and extend, initialise, wipe, hide, set active, type | VHDX on Windows CI, with chkdsk |
| Moves | Move, resize with a move, extend into space that isn't next to the partition, take space from another partition, split, align | Images (200 kills). On Windows the VHDX move test can freeze the machine, cause not found yet: don't move partitions on a real disk |
| Conversions | Primary ↔ logical, MBR ↔ GPT on data disks (up to 4 partitions to MBR) | VHDX on CI |
| Clone | Whole disk to an empty disk of the same or larger size, offline or live from shadow copies; new disk IDs; the last NTFS partition grows | VHDX on CI |
| PreOS | Queue a change to the Windows partition as a job; the agent runs and resumes it | Memory disks, and the agent on a VHDX in normal Windows |
| Health | SMART (ATA and NVMe), temperature, surface test, read benchmark | Parsers on spec-shaped data; the surface test on a VHDX |
| Recovery | Lost-partition scan and restore, NTFS deleted files, JPEG/PNG/PDF carving | NTFS images |
| Free up space | Folder sizes, largest files, duplicates, junk cleaner with preview | Folders |

## Not supported yet

Ferrodisk refuses these, or doesn't offer them, rather than doing them badly:

- Changing BitLocker-locked, hibernated or Fast Startup volumes, dynamic disks, or Storage Spaces.
- Merging two partitions that both hold files, and moving apps or folders to another drive (both need a file copier that keeps sparse files, streams, links and permissions).
- Converting a disk to MBR when it has more than 4 partitions; converting the Windows boot disk between BIOS and UEFI.
- Cloning to a smaller disk (shrink the source first); sector-by-sector clone; a final sync of changes made after a live clone's snapshot.
- Booting into WinPE: the agent is built and tested, but making the boot media and the one-time boot entry hasn't been run on a real PC.
- Secure erase (ATA Security Erase, NVMe Sanitize).
- FAT32 and exFAT undelete; NTFS ↔ FAT32 conversion; dynamic to basic.
- Windows To Go.

## Command line

`ferrodisk` works on this PC's disks (on Windows, as administrator) or on a disk image file with `--image`. Add `--log FILE` to any command to keep a log.

| Command | What it does |
| --- | --- |
| `ferrodisk list [--json] [--image IMG]` | Lists disks and partitions |
| `ferrodisk plan --image IMG --ops OPS.json [--apply --journal J]` | Simulates queued operations; `--apply` runs them through the same guard and journal as the window |
| `ferrodisk scan --image IMG [--deep]` | Finds partitions missing from the table |
| `ferrodisk deleted --image IMG --offset BYTES` | Lists deleted files on an NTFS volume |
| `ferrodisk surface --image IMG` | Reads every sector and lists unreadable ones |
| `ferrodisk bench --image IMG` | Measures read speed |
| `ferrodisk space PATH` / `ferrodisk dupes PATH` | Shows what uses space, and duplicate files |

`OPS.json` holds operations as the pending queue does, for example `[{"Move":{"id":1,"new_start":16777216}}]`.

## If something goes wrong

- **Apply stopped part-way:** start Ferrodisk again. It finds the journal and offers to carry on. Don't use other tools on that disk first.
- **"The disk changed since this plan was made":** something else touched the disk. Review the plan and apply it again.
- **"A program is using the volume":** close the program and try again, or queue the change for PreOS.
