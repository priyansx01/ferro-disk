# Milestones and starter issues

One GitHub milestone per phase. Issues are listed here and created once Phase 0 is approved. Every issue that touches writing links to its FAILURE-MODES.md rows.

## M0 Workspace and safety guard (Phase 0)
- Cargo workspace with 11 crates + `xtask` as stubs; `#![forbid(unsafe_code)]` outside `win`
- CI: Linux job (`core`, `pt`, `fs`) and Windows job (all crates)
- Spike: attach/detach a VHDX on `windows-latest`
- `core::guard`: `Guard::authorize`, `WriteToken`, `SafeWriter`, refusal reasons (G2–G4, G8)
- Physical path compiled out of debug builds + compile-fail test (G1)
- `xtask vhdx` commands: create, attach, partition, fill, verify, detach, delete, cleanup (P0-1, P0-3)
- Hash manifest format (P0-4)
- FAILURE-MODES lint test (P0-8)
- Elevation check and app manifest (P0-6)

## M1 Read-only view (Phase 1)
- Enumeration through SetupAPI and IOCTLs
- MSFT_Disk / MSFT_Partition / MSFT_Volume through `wmi`
- Detection flags: BitLocker, dynamic, Storage Spaces, USB bridge, RAID/VMD, hibernation, Fast Startup (L4, L17)
- Device-change refresh (L1)
- Disk model snapshot tests
- GPUI main window: sidebar, disk table, disk map, properties panel
- `ferrodisk list`

## M2 Planner and simple operations (Phase 2)
- Planner, simulator and invariants (L2, L18)
- Pending queue with undo/redo and before/after maps (G5)
- Apply / Discard / Undo top bar
- Journal format
- One issue per operation: create, delete, format, label, letter, NTFS shrink, NTFS extend, initialize, wipe, hide, set active, type ID
- Dependency scan (L7)
- Planner property tests

## M3 Raw moves (Phase 3)
- Journalled copy engine and resume (G6, G7, L9)
- Move and resize-with-move
- Extend into non-adjacent space
- Split, merge, allocate free space
- Align and primary↔logical
- MBR↔GPT without data loss
- Restart Manager lock list (L14)
- Kill-and-resume fault-injection harness

## M4 Clone and Migrate OS (Phase 4)
- Used-block clone (`FSCTL_GET_VOLUME_BITMAP`) and sector clone
- Clone to larger/smaller disk with per-partition resize
- VSS source and final delta sync (L6)
- bcdboot, new GUIDs, MountedDevices fix in offline SYSTEM hive (L12)
- Boot order (`{fwbootmgr}`, BootNext) and recovery partition move + reagentc (L2, L11)
- "Move Windows to a new disk" wizard (L5, L10, L11)
- Self-hosted Windows runner with Hyper-V for boot tests

## M5 PreOS (Phase 5)
- WinPE agent with text progress (L13)
- One-time boot entry (`bcdedit /bootsequence`)
- USB/ISO media builder with ADK detection
- Windows To Go creator

## M6 Health (Phase 6)
- ATA SMART and NVMe health log
- Temperature and plain-language status
- Surface test with bad-sector map
- Benchmark (sequential, 4K random, several queue depths)
- Secure erase / NVMe sanitize through the guard

## M7 Recovery (Phase 7)
- Quick partition scan (GPT backup header, MBR remnants)
- Deep partition scan (boot sectors and backups)
- MFT deleted-file recovery
- Signature carving: JPEG, PNG, HEIC, MP4, MOV, ZIP, DOCX, PDF
- Output-disk check (G9) and time-boxed partial results (L15)

## M8 Tools (Phase 8)
- Space treemap and large-file finder
- Duplicate finder (size → partial hash → BLAKE3)
- Junk cleaner with preview
- App/folder mover with junctions and known-folder updates (L7, L8)
- BitLocker manager
- VHD manager
- NTFS↔FAT32 safe subset
- Dynamic→basic (optional)

## M9 Release (Phase 9)
- CLI parity test
- Logs and exportable reports
- Dark and light themes; strings table
- MSI via cargo-wix
- Code signing
- User guide
