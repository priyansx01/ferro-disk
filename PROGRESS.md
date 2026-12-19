# Progress

Each phase ends with `cargo build`, `cargo clippy -- -D warnings` and `cargo test` green, this file and FAILURE-MODES.md updated, and approval before the next phase starts. A phase is never marked done while a test fails.

**Current phase:** planning done, Phase 0 next (waiting for approval).

## Phase 0: workspace, safety guard, VHDX harness
- [ ] Pre-mortem written and added to FAILURE-MODES.md
- [ ] Cargo workspace with all 11 crates and `xtask` as stubs; `#![forbid(unsafe_code)]` everywhere except `win`
- [ ] CI: Linux job for `core`/`pt`/`fs`, Windows job for the rest
- [ ] Spike: attach and detach a VHDX on a hosted Windows runner
- [ ] `core::guard`: `Guard::authorize`, `WriteToken`, `SafeWriter`, refusal reasons
- [ ] Physical-disk path compiled only in release builds with `physical-writes`; compile-fail test for debug
- [ ] `xtask vhdx create | attach | partition | fill | verify | detach | delete | cleanup`
- [ ] Hash manifest: BLAKE3 per file and per 1 MiB block
- [ ] FAILURE-MODES.md complete; lint test that every named test exists
- Exit: debug build cannot write a physical disk; 1 GiB VHDX with 1,000 files round-trips with a clean manifest check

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
