# Progress

Each phase ends with `cargo build`, `cargo clippy -- -D warnings` and `cargo test` green, this file and FAILURE-MODES.md updated, and approval before the next phase starts. A phase is never marked done while a test fails. (For the overnight build of 19-20 December 2026, Priyansh approved running the phases back to back.)

Legend: **[x]** built and tested (tests pass on Linux, or in Windows CI where noted). **[~]** built and compiles for Windows, but not yet seen working on real Windows. **[ ]** not started.

**Current phase:** all ten phases have a PR. Build, clippy and tests pass on Linux and Windows. The VHDX job passes except the Windows move test, which can freeze the CI machine (P3-19, cause not found). Phases 0-2 are built and tested; 3-9 are partly built, because of that freeze, the read-only window and checks that need a real PC or a Hyper-V VM. See notes under each phase, and the "Not met" exit criteria.

## Phase 0: workspace, safety guard, VHDX harness
- [x] Pre-mortem written and added to FAILURE-MODES.md (P0-1 to P0-13)
- [x] Cargo workspace with all 11 crates, `xtask` and `tests`; `unsafe_code = "forbid"` everywhere except `win`, where every `unsafe` block needs a `SAFETY:` comment (clippy denies it otherwise)
- [x] CI: Linux job (fmt, clippy, tests, release build with `physical-writes`), Windows job (build, clippy, tests), and a `vhdx` job; failures show up as annotations on the pull request
- [x] Spike: attach and detach a VHDX on a hosted Windows runner (the `vhdx` CI job passes)
- [x] `core::guard`: `Guard::authorize`, `WriteToken`, `SafeWriter`, refusal reasons; writes need a `WriteProof` only the guard can make
- [x] Physical-disk path compiled only in release builds with `physical-writes`; compile-fail test for debug
- [x] `xtask vhdx create | attach | partition | fill | verify | detach | delete | cleanup | roundtrip` (tested in the `vhdx` CI job; fill and verify also work on any folder, on any OS)
- [x] Hash manifest: BLAKE3 per file and per 1 MiB block, plus raw-range block manifests
- [x] FAILURE-MODES.md complete; lint test that every named test exists
- [x] Brought forward from Phase 2 because the harness needs it: `pt` crate reads and writes GPT (both copies, CRCs) and MBR with EBR chains, checked against tables written by util-linux sfdisk, with a power-cut test for the GPT writer
- Exit: debug build cannot write a physical disk (**met**: compile-fail test and refusal test). 1 GiB VHDX with 1,000 files (218 MiB of data) round-trips with a clean manifest check, before and after re-attaching (**met** in the `vhdx` CI job on `windows-latest`, 19 Dec 2026)

Notes:
- Built and tested on Linux: everything in `core`, `pt`, the harness's fill and verify, and the FAILURE-MODES lint.
- Windows-only code (`win`, the VHDX side of `xtask`) is written against the `windows` 0.62.2 crate and passes its VHDX tests on GitHub's `windows-latest` runners (Windows Server, elevated). It hasn't run on a Windows 10 or 11 desktop PC yet.

## Phase 1: read-only view
- [x] Pre-mortem added to FAILURE-MODES.md (P1-1 to P1-9)
- [x] Disk, partition and volume enumeration through IOCTLs and volume APIs (tested in the `vhdx` CI job), each disk on its own thread with a time limit (WMI's MSFT_* classes not needed yet; the raw tables are read with our own `pt` code)
- [x] Platform-free inventory: partition roles, file systems from boot sectors (FAT32, NTFS, exFAT checked against real mkfs images), used space, free gaps, plain-language notes
- [~] Detection flags: BitLocker locked/unlocked, dynamic, Storage Spaces, USB bridge, RAID, hibernation and Fast Startup (via `hiberfil.sys`), system disk, boot disk (rules tested on images; the Windows side runs in CI)
- [x] Device-change refresh (`CM_Register_Notification`; notification on VHDX attach tested in CI)
- [~] GPUI main window: top bar (Apply/Discard/Undo shown, disabled), sidebar, disk cards with to-scale maps and used-space bars, properties panel, read-only banner; asks for administrator rights at start (UAC) because GPUI's own manifest rules out a `requireAdministrator` one. Compiles and passes clippy for Windows; not yet looked at on a screen
- [x] `ferrodisk list` and `ferrodisk list --json`; `--image` reads a disk image on any OS
- Exit: matches Disk Management on two real machines with zero writes. **Partly met:** the CI test `inventory_matches_get_partition` passes: every partition's offset and size matches Windows' `Get-Partition` on the runner (19 Dec 2026). Checking it against Disk Management on two of your own PCs, and looking at the window, is still to do.

Notes:
- Known gap (P1-9): hibernation can't be checked on a volume with no mount path. Phase 2 must refuse to change such a volume.
- CI builds a debug `ferrodisk-gui.exe` and `ferrodisk.exe` as a downloadable artifact. Debug builds can't write to any real disk, so they're safe to try.

## Phase 2: planner, queue, journal, simple operations
- [x] Pre-mortem added to FAILURE-MODES.md (P2-1 to P2-11)
- [x] Planner, simulator and invariants (no overlap, 1 MiB aligned, in range, GPT 128 / MBR 4 primaries, 2 TiB MBR limit, EBR room for logicals); every refusal and size limit has a plain reason
- [x] Pending queue with undo/redo, plan id, stale-snapshot check and re-planning on a fresh read
- [ ] Before/after maps and the Apply / Discard / Undo bar in the window (the window is still read-only)
- [x] Journal: two hashed slots plus a staging area, crash-safe
- [x] Progress that never goes backwards, with a heartbeat
- [x] Platform-free executor: table writes and wipes through the guard, file-system work through a `Volumes` trait; property test on disks full of random data
- [x] Windows `Volumes`: lock/dismount, format (PowerShell `Format-Volume` for now), label, letter, NTFS shrink (`FSCTL_SHRINK_VOLUME`) and extend (`FSCTL_EXTEND_VOLUME`); tested on VHDX in CI
- [x] Operations: create, delete, format, label, letter, NTFS shrink/extend, initialise, wipe (zero, random, DoD 3-pass), hide, set active, type ID
- [~] Dependency scan: env vars, PATH, known folders, services, page files, WSL, installed programs (matching tested on Linux, gathering tested in Windows CI); not yet shown before delete in the window
- [ ] `ferrodisk` command-line operations (planned with Phase 9's CLI parity)
- Exit: every operation passes its VHDX test with hashes and clean chkdsk (**met** in the `vhdx` CI job on `windows-latest`, 19 Dec 2026: all four `vhdx_ops` tests pass, including chkdsk; the first run found two bugs, fixed in this branch); planner proptest holds for 10,000 cases (**met**)

Notes:
- Gutmann 35-pass wipe isn't offered; DoD 3-pass is the strongest so far.
- Formatting goes through PowerShell's `Format-Volume`; a direct API call can replace it later.

## Phase 3: raw data moves
- [x] Pre-mortem added to FAILURE-MODES.md (P3-1 to P3-16)
- [x] Journalled copy engine (`core::mover`): overlap-safe chunk order, source hashes saved first, staging for chunks that overlap their own source, BLAKE3 check of every chunk before writing and of the whole destination after; resumes after a power cut or a kill
- [x] Move, with the partition "parked" under a type Windows doesn't mount while its data is in flight; boot-sector start fixed afterwards (NTFS, FAT, exFAT with its checksum)
- [x] Built from basic operations (`core::compose`): resize-with-move, extend into non-adjacent space, allocate space from one partition to another, split (files stay in the first part), align
- [x] Primary ↔ logical (MBR, table only), MBR ↔ GPT for data disks (table only; up to 4 partitions to MBR)
- [x] Resume after a restart: the journal keeps the plan's base layout, so `exec::resume` carries on from the operation and chunk it stopped at
- [~] All of the above on Windows (`vhdx_moves`). Conversions and logical → primary pass. **The NTFS move stopped half-way and resumed is not reliable on Windows**: it passed 14 CI runs in a row, then froze the whole CI machine on six of seven runs (no log, not even the step time limit fired). The cause isn't found; see P3-19. Don't use moves on a real disk until it is
- [ ] Merge partitions that both hold files (needs the file-level copier, so it isn't offered)
- [ ] Restart Manager list of programs holding a volume
- [ ] Shutdown block, sleep prevention and AC-power check around Apply
- [ ] Moves and conversions in the window and the command line (the window is still read-only)
- Exit: each move survives 200 random kills and resumes to identical hashes. **Met on image files**: `two_hundred_random_kills` kills a real process 200 times across repeated moves and checks every finished move byte for byte; in-process property tests add 300 random power-cut sequences in the copy engine and 200 random plans with cuts through the executor. On VHDX the move is interrupted once and resumed (see the `vhdx` job).

Notes:
- Moves and conversions are refused on the system and boot disks; those need PreOS (Phase 5).
- The journal file grows to about 70 MiB on its first move, because the hash list sits after a 64 MiB staging area. Making it sparse is a small later fix.

## Phase 4: clone and Migrate OS
- [x] Pre-mortem added to FAILURE-MODES.md (P4-1 to P4-13)
- [x] `ferrodisk-clone`: used-block map (NTFS `$Bitmap` via the `ntfs` crate, FAT32 FAT, anything else whole), copy with BLAKE3 read-back check, new disk and partition IDs, MBR boot code kept, last NTFS partition grown on a larger target; checked on mkntfs and mkfs.vfat images
- [x] Windows: VSS shadow copies (through WMI's `Win32_ShadowCopy`) as live sources, offline and live clone of a two-volume VHDX onto a larger VHDX with hashes, chkdsk and both disks online (`vhdx_clone`, passes in the `vhdx` CI job)
- [~] MountedDevices fix in the clone's offline SYSTEM hive (tested on a stand-in hive in CI); `bcdboot` and one-time boot order commands built but not run (they'd touch the runner's own boot setup)
- [ ] Smaller target with per-partition shrink (refused for now, with what to shrink first)
- [ ] Sector-by-sector mode, final delta sync after a live clone, BitLocker suspend, recovery partition move with `reagentc`
- [ ] Storage-driver check against INACCESSIBLE_BOOT_DEVICE
- [ ] "Move Windows to a new disk" wizard in the window
- [ ] Self-hosted Windows runner with Hyper-V
- Exit: cloned Windows VHDX boots as C: in Hyper-V. **Not met**: GitHub's hosted runners can't run Hyper-V guests, so no cloned Windows has been started yet.

## Phase 5: PreOS
- [x] Pre-mortem added to FAILURE-MODES.md (P5-1 to P5-10)
- [x] `ferrodisk-preos`: job file with a BLAKE3 hash, disk found by identity rather than number, refusal when the disk changed (unless the job already started there), runs or resumes the plan through the journalled executor, console progress line, result file for Windows
- [x] PreOS-mode layout (the running Windows partition may change; every other protection stays), guard in PreOS mode accepts the system disk; tested on memory disks including a forced power-off part-way through a move
- [x] `ferrodisk-agent.exe`: runs a queued shrink and move against a VHDX in normal Windows, killed part-way and started again (`vhdx_agent`, passes in the `vhdx` CI job); it hasn't run inside WinPE yet
- [~] One-time boot (`bcdedit` ramdisk entry plus `bootsequence`) and WinPE media steps (copype, DISM, MakeWinPEMedia) built as commands with tests; not run, because the runner has no WinPE add-on and changing its boot setup isn't safe
- [~] ADK and WinPE add-on detection
- [ ] Windows To Go
- [ ] Queuing a PreOS job from the window
- Exit: queued move on a locked volume completes in a Hyper-V VM, including after a forced power-off. **Not met in a VM** (needs a self-hosted Hyper-V runner). The same agent code finishes a queued move of the system partition after a forced power-off on a memory disk, and the agent executable finishes a move on a VHDX after being killed.

## Phase 6: health
- [x] Pre-mortem added to FAILURE-MODES.md (P6-1 to P6-6)
- [x] ATA SMART attributes and thresholds, NVMe health log, temperature and power-on hours, with a plain status and reasons (parsers tested on buffers laid out as the specs give them)
- [~] Windows: NVMe log through the storage protocol query, ATA through SMART_RCV_DRIVE_DATA; on CI only the "not available" answer of a VHDX is checked (the runner has no real drive)
- [x] Surface test with an exact bad-sector map and a time limit (partial results)
- [x] Read benchmark (sequential and random 4 KiB); also run on a VHDX in CI
- [ ] Secure erase (ATA Security Erase / NVMe Sanitize)
- [ ] Health in the window
- Exit: SMART matches a reference tool on real SATA and NVMe drives. **Not met**: no real drive was available; checking against CrystalDiskInfo or smartctl on your PCs is still to do.

## Phase 7: recovery
- [x] Pre-mortem added to FAILURE-MODES.md (P7-1 to P7-8)
- [x] Lost-partition scan: quick (MiB boundaries and sector 63) and deep (every sector), NTFS/FAT32/exFAT boot sectors, NTFS backup boot sector when the first is wiped, MFT check; time limit with partial results
- [x] Restore a found partition's table entry at its exact place through the normal queue and guard
- [x] NTFS deleted files: list records no longer in use, recover their data (tested on an mkntfs image with the record marked deleted as NTFS does)
- [x] JPEG, PNG and PDF carving from raw bytes
- [x] Recovered files refused on the source disk (the Windows side that maps a folder to its disk is still to do)
- [ ] Recovery in the window and the command line; FAT32 and exFAT undelete; fixing a damaged first boot sector during restore
- Exit: 100% of seeded deleted partitions and ≥95% of seeded files recovered. **Partly met** on images: every seeded lost partition (two cases) and the seeded deleted file were recovered; a larger seeded set on VHDX is still to do.

## Phase 8: tools
- [x] Pre-mortem added to FAILURE-MODES.md (P8-1 to P8-5)
- [x] Space analyser (folder sizes, largest files, squarified treemap layout), duplicates (size, then BLAKE3), junk cleaner with preview, all tested on temporary folders
- [ ] Treemap and tools in the window
- [ ] App/folder mover with junctions and known-folder updates (needs the file-level copier)
- [~] BitLocker: lock state is detected and locked volumes are refused (Phase 1); suspend and manage not built. VHD manager: the harness's create, attach, detach and delete (Phase 0) work, but there is no user-facing VHD manager yet
- [ ] NTFS↔FAT32 (safe subset), dynamic→basic (not offered)
- [x] VHDX test for the three tools on a real NTFS volume (`vhdx_tools`): exact sizes, a junction that must not be counted or followed, a folder that can't be listed reported with its reason (checked by the tools crate's Linux test; the Windows runner holds the backup privilege, so it can list a folder denied to everyone), one duplicate group, and the cleaner keeping a file held open, a recent file and a file reached through a junction out of Temp. Passes in the `vhdx` CI job
- Exit: every tool has a VHDX test; unsupported cases listed in UI and guide. **Not met**: the VHDX test covers the space walk, duplicates and junk cleaner, but the tools aren't in the window yet; the unsupported cases are listed in the user guide.

## Phase 9: polish and release
- [x] Pre-mortem added to FAILURE-MODES.md (P9-1 to P9-4)
- [x] Command line: `list`, `plan` (simulate, `--apply` through the guard and journal), `scan`, `deleted`, `surface`, `bench`, `space`, `dupes`, and `--log FILE` on every command; tested on images and folders
- [ ] Commands for this PC's disks beyond `list` (health, clone, PreOS jobs)
- [x] User guide with what works, where it was checked, and what isn't supported (docs/USER-GUIDE.md)
- [~] Release, MSI (cargo-wix) and code-signing steps written down (docs/RELEASE.md); not run
- [ ] Dark and light themes, strings table in the window
- Exit: CLI parity test passes; signed MSI installs and uninstalls on Windows 10 and 11. **Not met**: the window is still read-only, so there is nothing for the command line to match yet, and no MSI has been built or signed.
