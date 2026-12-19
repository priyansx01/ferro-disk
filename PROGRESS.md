# Progress

Each phase ends with `cargo build`, `cargo clippy -- -D warnings` and `cargo test` green, this file and FAILURE-MODES.md updated, and approval before the next phase starts. A phase is never marked done while a test fails. (For the overnight build of 19-20 December 2026, Priyansh approved running the phases back to back.)

Legend: **[x]** built and tested (tests pass on Linux, or in Windows CI where noted). **[~]** built and compiles for Windows, but not yet seen working on real Windows. **[ ]** not started.

**Current phase:** Phase 0 built; see notes under it.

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
- [ ] Disk, partition and volume enumeration (SetupAPI, IOCTLs, MSFT_* WMI classes)
- [ ] Detection flags: BitLocker, dynamic, Storage Spaces, USB bridge, RAID/VMD, hibernation, Fast Startup
- [ ] Device-change refresh (`CM_Register_Notification`)
- [ ] GPUI main window: sidebar, disk table, to-scale disk map, properties panel
- [ ] `ferrodisk list`
- Exit: matches Disk Management on two real machines with zero writes

## Phase 2: planner, queue, journal, simple operations
- [ ] Planner, simulator and invariants (no overlap, 1 MiB aligned, in range, table limits)
- [ ] Pending queue with undo/redo; before/after maps; Apply / Discard / Undo bar
- [ ] Re-enumerate and re-plan on Apply
- [ ] Journal format and A/B slots
- [ ] Create, delete, format, label, letter, NTFS shrink/extend, initialize, wipe, hide, set active, type ID
- [ ] Dependency scan before delete, wipe or letter change
- Exit: every operation passes its VHDX test with hashes and clean chkdsk; planner proptest holds for 10,000 cases

## Phase 3: raw data moves
- [ ] Journalled copy engine with overlap handling and resume
- [ ] Move, resize-with-move, extend into non-adjacent space, split, merge, allocate free space, align, primary↔logical, MBR↔GPT
- [ ] Restart Manager lock-holder list
- Exit: each move survives 200 random kills and resumes to identical hashes

## Phase 4: clone and Migrate OS
- [ ] Used-block and sector clone; larger/smaller target with per-partition resize
- [ ] VSS source with final delta sync
- [ ] bcdboot, new GUIDs, MountedDevices fix, boot order, recovery partition move + reagentc
- [ ] "Move Windows to a new disk" wizard
- [ ] Self-hosted Windows runner with Hyper-V
- Exit: cloned Windows VHDX boots as C: in Hyper-V

## Phase 5: PreOS
- [ ] WinPE agent, one-time boot entry, text progress, return to Windows
- [ ] Bootable USB/ISO builder with ADK detection
- [ ] Windows To Go creator
- Exit: queued move on a locked volume completes in a Hyper-V VM, including after a forced power-off

## Phase 6: health
- [ ] ATA SMART, NVMe health log, temperature, plain-language status
- [ ] Surface test with bad-sector map, benchmark
- [ ] Secure erase / NVMe sanitize through the guard
- Exit: readings match a second tool on SATA SSD, NVMe and HDD

## Phase 7: recovery
- [ ] Quick and deep lost-partition scan
- [ ] MFT deleted-file recovery, signature carving
- [ ] Output forced onto a different disk; time-boxed partial results
- Exit: 100% of seeded deleted partitions and ≥95% of seeded files recovered

## Phase 8: tools
- [ ] Treemap, large files, duplicates, junk cleaner with preview
- [ ] App/folder mover with junctions and known-folder updates
- [ ] BitLocker manager, VHD manager
- [ ] NTFS↔FAT32 (safe subset), dynamic→basic (optional)
- Exit: every tool has a VHDX test; unsupported cases listed in UI and guide

## Phase 9: polish and release
- [ ] CLI parity, logs and exportable reports
- [ ] Dark and light themes, strings table
- [ ] MSI via cargo-wix, code signing, user guide
- Exit: CLI parity test passes; signed MSI installs and uninstalls on Windows 10 and 11
