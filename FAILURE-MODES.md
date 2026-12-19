# Failure modes

Every known way a partition manager loses data, hangs, confuses the user or leaves a machine unbootable, each mapped to a guard in code and a test that proves it. Update this file in every phase: the pre-mortem adds rows before any code is written, and a lint test (Phase 0) fails if a named test does not exist.

Status: **planned** (no code yet), **guarded** (code and test exist, but the test only runs on Windows and hasn't been seen passing yet), **tested** (test passes in CI; Windows-only tests run on GitHub's `windows-latest` runners). The lint test `failure_modes_tests_exist` fails if a guarded or tested row names a test that doesn't exist.

## Lessons from existing tools

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| L1 | Stale disk info: tool kept using data from before a Storage Space was deleted and refused to clone | Re-enumerate all disks before planning and again right before Apply; `CM_Register_Notification` marks the view stale and the window re-reads every disk (Phase 1); plans carry the snapshot generation and are rejected if it changed (Phase 2) | `device_change_triggers_refresh` (VHDX attach); `apply_rejects_stale_snapshot`; `replan_on_fresh_read_detects_changes` | 1, 2 | guarded |
| L2 | Size silently capped by the recovery partition right after C: | Simulator returns every size limit with a reason; planner offers "move recovery partition to end" and re-registers WinRE with `reagentc` | `resize_limit_has_reason`; `recovery_move_reregisters_winre` (VHDX with WinRE layout) | 2, 3 | planned |
| L3 | Looked frozen during a long single-core analysis | Progress model with named phases, done/total, speed, ETA and a 500 ms heartbeat; analysis split across threads | `progress_heartbeat_never_stalls`; `analysis_uses_multiple_threads` | 1, 3 | planned |
| L4 | Non-bootable target (Storage Spaces virtual disk) offered for Migrate OS | Detection flags for Storage Spaces (bus type and GPT type), dynamic (GPT LDM types, MBR 0x42), USB bridge, BitLocker, RAID (Phase 1, each with a plain note); migrate wizard filters targets and shows each reason (Phase 4) | `detect_flags_from_fixtures`; `dynamic_and_storage_spaces_from_partition_types`; `migrate_rejects_storage_space_target` (Phase 4) | 1, 4 | planned |
| L5 | Confusing "Create As: E:" during migration | Wizard text explains the temporary letter and that the clone is C: once Windows starts from it; all strings in one table | `migrate_summary_mentions_final_letter` (string snapshot) | 4 | planned |
| L6 | Changes after the VSS snapshot lost | Wizard warns; offers a final delta sync or doing the copy in PreOS | `delta_sync_copies_post_snapshot_writes` (VHDX) | 4 | planned |
| L7 | Hidden dependencies broke after deleting a volume (known folders, TEMP, PATH, services, junctions) | Dependency scan before delete, wipe or letter change: env vars, PATH, known folders, services, page files, WSL and installed programs are read from the registry (Phase 2), each with a plain consequence and fix. Scheduled tasks, junctions and Docker data are not scanned yet, and the window doesn't show the list yet (no editing UI) | `dependency_scan_finds_known_folder`; `dependency_scan_finds_service`; `dependency_scan_finds_junction`; `dependency_scan_finds_path_entry`; `dependency_scan_reads_this_pc` | 2 | guarded |
| L8 | File-level copy expanded sparse files and made the target folder hidden/system | File copier preserves sparse ranges, ADS, hard links, reparse points, ACLs, timestamps; never copies root-directory attributes | `file_copy_preserves_sparse`, `..._ads`, `..._hardlinks`, `..._reparse`, `..._acl`; `root_attributes_not_copied` | 4, 8 | planned |
| L9 | Long copy stopped by a restart | Every long job journalled and resumable; `ShutdownBlockReasonCreate`, `SetThreadExecutionState`; refuse to start on battery | `long_job_requires_ac` (mocked power); `kill_and_resume_*` (Phase 3 harness) | 3 | planned |
| L10 | Paywall at the last step | Preflight checks every requirement (edition, space, power, locks, target validity) before a wizard starts | `wizard_preflight_runs_before_first_page` | 2, 4 | planned |
| L11 | Too many manual steps to move Windows | One "Move Windows to a new disk" wizard including UEFI boot order (`bcdedit {fwbootmgr}` / BootNext) | `migrate_wizard_end_to_end` (Hyper-V boot test) | 4 | planned |
| L12 | Cloned disk won't boot (boot order, controller driver, duplicate disk IDs) | Set boot order; check storage driver is boot-start in the cloned SYSTEM hive; regenerate disk signature and GUIDs; run bcdboot; offer boot repair | `clone_regenerates_ids`; `clone_checks_boot_start_driver`; `clone_boots_in_hyperv` | 4 | planned |
| L13 | PreOS progress jumped backwards or sat for hours | Progress clamped to be monotonic per job; per-phase reporting (Phase 2); log file in PreOS (Phase 5) | `progress_never_decreases` (proptest over phase updates) | 2, 5 | tested |
| L14 | "Can't lock the partition" with no explanation | Restart Manager lists holding apps; offer close or PreOS, plain-language message | `lock_failure_lists_holders` (test process holds a handle on VHDX volume) | 3 | planned |
| L15 | Recovery scan stuck at 99% | Progress counts real work units; each step time-boxed; partial results reported | `scan_time_box_returns_partial_results` | 7 | planned |
| L16 | Users told to back up first | Built-in backup to another disk offered before risky operations | `risky_op_offers_backup`; `backup_restore_roundtrip` (VHDX) | 3, 4 | planned |
| L17 | Encrypted or hibernated volumes corrupted | Suspend BitLocker for one reboot before clone; refuse to modify hibernated or Fast Startup volumes (the guard's refusals exist and are tested since Phase 0; detection comes in Phase 1) | `guard_refuses_hibernated_volume`; `guard_refuses_fast_startup_volume`; `clone_suspends_bitlocker_once` | 1, 2, 4 | planned |
| L18 | Slow SSD after cloning (misaligned partitions) | Planner aligns every start and size it chooses to 1 MiB; simulator invariant (existing partitions are kept as they are unless moved) | `planner_always_aligns_1mib` (proptest, 10,000 cases) | 2 | tested |

## Golden-rule guards

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| G1 | Development write hits a physical disk | `Guard::authorize_confirmed` (the only way to authorise a real disk) is compiled only with `cfg(not(debug_assertions))` + `physical-writes`; `Guard::authorize` refuses physical disks | `debug_build_has_no_physical_path` (trybuild compile-fail); `debug_build_refuses_physical_disk` | 0 | tested |
| G2 | Wrong physical disk selected | User types the model name; token stores kind, path, model, serial, size, sector sizes, table fingerprint and flags; `SafeWriter::open` re-checks all of them | `token_rejects_identity_change`; `confirmation_must_match_model` | 0 | tested |
| G3 | System or boot disk modified live | Guard refuses unless it runs in PreOS mode. System-disk detection (Windows directory's volume → disk numbers) is in `ferrodisk-win::query`; if detection fails the disk is treated as the system disk. Boot-disk (ESP) detection comes in Phase 1 | `guard_refuses_system_disk_outside_preos` | 0 | tested |
| G4 | Write outside planned ranges | `SafeWriter` range fence and sector-alignment check; hard error, logged with plan id | `write_outside_extent_is_error` | 0 | tested |
| G5 | Apply runs a plan the user never saw | Only queue contents are executed; the plan id (BLAKE3 of base layout, snapshot generation and every operation) is the token's plan id and is journalled | `apply_executes_only_queued_plan` | 2 | tested |
| G6 | Crash mid-move loses data | Journal A/B slots, write-through, chunk saved before overlapping write | `kill_and_resume_*`; `torn_journal_write_recovers` | 3 | planned |
| G7 | Copy silently corrupt | BLAKE3 per 1 MiB block of source and destination before releasing old extents | `copy_verify_detects_flipped_bit` | 3 | planned |
| G8 | Unsupported disk modified | Guard refuses locked BitLocker, dynamic, Storage Spaces, RAID/VMD, hibernated, Fast Startup, read-only and offline disks, each with a plain reason. Phase 0 sets Storage Spaces, RAID, USB, read-only and offline from the bus type and disk attributes; the other flags are detected in Phase 1 | `guard_refusals_have_reasons` | 0, 1 | tested |
| G9 | Recovery writes over the data being recovered | Output path must be on a different physical disk | `recovery_refuses_same_disk_output` | 7 | planned |

## Phase 0 pre-mortem

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| P0-1 | Harness writes to a real disk after disk numbers shift | Address disks only by the path `GetVirtualDiskPhysicalPath` returns for the attached handle, never by number; then check the disk at that path is backed by the expected file | `harness_handle_survives_disk_renumbering` | 0 | tested |
| P0-2 | Bus-type check fooled by an odd device | A disk is `Virtual` only if its bus is `BusTypeFileBackedVirtual` *and* `GetStorageDependencyInformation` names its file; the guard then requires that file to be inside a `ferrodisk-harness` folder (absolute path, no `..`) | `guard_virtual_requires_file_backed_and_temp_path`; `harness_vhdx_is_identified_as_virtual_in_harness` | 0 | tested |
| P0-3 | Leftover attached VHDX confuses later tests | RAII handle detaches on drop; `xtask vhdx cleanup` at start and end of CI | `vhdx_detaches_on_panic` | 0 | tested |
| P0-4 | Manifest misses corruption | BLAKE3 per file and per 1 MiB block of each file; `BlockManifest` does the same for raw disk ranges | `manifest_detects_flipped_bit`; `block_manifest_detects_flipped_bit` | 0 | tested |
| P0-5 | CI cannot attach VHDX | `vhdx` CI job on `windows-latest` runs the VHDX tests and a 1 GiB, 1,000-file roundtrip; self-hosted runner if it fails | `vhdx_roundtrip_1000_files` | 0 | tested |
| P0-6 | Harness or app not elevated | `xtask` checks elevation first with a plain message; the app's `requireAdministrator` manifest comes with the GUI in Phase 1 | `not_elevated_message` | 0 | tested |
| P0-7 | GPUI minor release breaks build | `gpui =0.3.0`, `windows =0.62.2` pinned, toolchain pinned to Rust 1.100.1 in `rust-toolchain.toml`, committed `Cargo.lock` | CI build on Linux and Windows | 0 | tested |
| P0-8 | This file drifts from the code | Lint test parses this file and checks each named test exists | `failure_modes_tests_exist`; `lint_catches_a_missing_test` | 0 | tested |
| P0-9 | Code outside the guard writes a sector | `BlockWrite::write_at` needs a `WriteProof`, which only `ferrodisk-core` can construct, and only `SafeWriter` holds one | `write_proof_cannot_be_forged` (trybuild compile-fail) | 0 | tested |
| P0-10 | A crash while the partition table is rewritten leaves no valid table | GPT writer writes the backup copy first, flushes, then the primary; EBR chains are written before sector 0 | `gpt_torn_write_leaves_a_valid_copy` (power cut at every write, torn and clean, 512 and 4096-byte sectors) | 0 | tested |
| P0-11 | A malformed table (bad CRC, overlap, EBR loop) is trusted | Reader checks header and entry-array CRCs, self LBA, usable range, overlaps, duplicate GUIDs; falls back to the backup copy and reports which copy was used; EBR chains are bounded and loop-checked | `gpt_header_crc_detected_and_backup_used`; `gpt_entries_crc_detected`; `gpt_both_copies_bad_is_error`; `mbr_ebr_loop_detected`; `mbr_overlap_and_signature_checked` | 0 | tested |
| P0-12 | Our table writer disagrees with what other tools write | Fixtures written by util-linux sfdisk; Ferrodisk must read them and rewrite the GPT byte-identically | `reads_sfdisk_gpt`; `rewritten_sfdisk_gpt_is_byte_identical`; `reads_sfdisk_mbr_with_logicals` | 0 | tested |
| P0-13 | A harness disk name escapes the harness folder | Names may only use letters, digits, `-` and `_` | `names_cannot_escape` | 0 | tested |

## Phase 1 pre-mortem (read-only view)

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| P1-1 | The "read-only" view writes something | Enumeration opens disks with `GENERIC_READ` only; the write trait still needs the guard's proof, and a read handle refuses writes even with a token; the CLI and GUI never ask the guard for a token | `read_handle_cannot_write` | 1 | tested |
| P1-2 | One dead or slow disk freezes the whole list | Every disk is read on its own thread with a 15-second limit; a slow disk becomes an error line, the rest still show | `enumeration_times_out_slow_disk` | 1 | tested |
| P1-3 | Wrong file system shown, so the user picks the wrong partition | File system read from the boot sector, checked against images made by mkfs.vfat, mkntfs and mkfs.exfat; Windows' own name is used for unlocked BitLocker volumes | `real_boot_sectors_are_recognised`; `inventory_of_a_windows_like_disk` | 1 | tested |
| P1-4 | A tiny partition (MSR, ESP) is invisible next to a 2 TB one | Disk map gives every block a minimum width and keeps disk order | `disk_map_min_width_and_order`; `map_layout_properties` (proptest); `map_blocks_cover_the_bar_and_stay_visible` | 1 | tested |
| P1-5 | A damaged table is shown as an empty disk, inviting "Initialise" | Damaged tables are shown as damaged, marked read-only, with the reason; a GPT read from its backup copy says so | `damaged_and_empty_disks` | 1 | tested |
| P1-6 | The list disagrees with Windows | Integration test compares every partition's offset and size with `Get-Partition` on the CI machine | `inventory_matches_get_partition`; `inventory_lists_harness_vhdx` | 1 | tested |
| P1-7 | Locked BitLocker or hibernated volumes not noticed | `-FVE-FS-` signature plus no file system from Windows means locked; `hiberfil.sys` with an active header (or unreadable) on a volume other than the running Windows means hibernated; both set guard flags and notes | `detect_flags_from_fixtures` | 1 | tested |
| P1-8 | Not elevated: an empty list looks like "no disks" | The window starts itself again elevated (UAC prompt) and, if refused, says plainly that administrator rights are needed; `ferrodisk list` says the same. (A `requireAdministrator` manifest isn't possible: GPUI embeds its own manifest and an executable can carry only one) | `not_elevated_message` | 1 | tested |
| P1-9 | Hibernation can't be checked on a volume without a mount path | The planner refuses to resize or relabel an NTFS volume with no mount path (delete and format are still allowed, since they destroy the file system anyway) | `unmounted_ntfs_hibernation_unknown_is_refused` | 1, 2 | tested |

## Phase 2 pre-mortem (planner, queue, journal, simple operations)

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| P2-1 | A plan is applied to a disk that changed since it was made | The queue records the snapshot generation; Apply re-reads, refuses a stale plan, and can re-plan the same operations on the fresh read | `apply_rejects_stale_snapshot`; `replan_on_fresh_read_detects_changes` | 2 | tested |
| P2-2 | A table write, EBR or new-partition clearing lands on a neighbouring partition's data | The guard's token covers only the table areas, EBR sectors, new partitions' first MiB and wiped ranges; a property test applies random plans to a disk full of random data and checks every kept partition byte for byte | `random_plans_keep_untouched_partitions`; `simple_operations_apply_and_keep_other_data`; `mbr_with_logicals_keeps_data` | 2 | tested |
| P2-3 | A logical partition's EBR overwrites the MBR (found by the property test) | Logical partitions must start at 2 MiB or later, with the MiB before each one free | `random_plans_keep_untouched_partitions`; `mbr_limits` | 2 | tested |
| P2-4 | Shrinking below the data, or leaving the file system no room | Minimum size is used space plus 10% (at least 64 MiB, or a quarter of small partitions), with the reason shown; only NTFS resizes in place | `shrink_respects_used_space` | 2 | tested |
| P2-5 | A volume in use is deleted, wiped or formatted under a program | The volume is locked and dismounted first; if a program holds it, Apply stops with a plain message (the list of programs comes with the Restart Manager in Phase 3) | `vhdx_wipe_hide_type_delete` | 2 | guarded |
| P2-6 | Windows keeps using the old partition size after a resize | NTFS shrinks first while mounted; the volume is dismounted while its entry changes; extend checks Windows sees the new length before growing the file system | `vhdx_shrink_and_extend_keep_files` | 2 | tested |
| P2-7 | A crash in the middle of Apply goes unnoticed | The journal records each operation before and after it runs (two slots, hashed, synced); an interrupted Apply leaves "running, operation N" for the next start to report | `interrupted_apply_is_journalled`; `torn_journal_write_recovers` | 2 | tested |
| P2-8 | An old file system's signature resurfaces inside a new partition | The first MiB of every new partition is cleared before the table points at it | `simple_operations_apply_and_keep_other_data` | 2 | tested |
| P2-9 | Partitions an older tool left unaligned make the whole disk unplannable | Existing partitions are accepted as they are while the plan doesn't move or resize them | `existing_unaligned_partitions_are_kept` | 2 | tested |
| P2-10 | A locked, hibernated, Windows or dynamic partition is changed | Such partitions (and damaged, dynamic, Storage Spaces, RAID, read-only or offline disks) carry a reason the simulator returns for every operation on them | `protected_partitions_refuse_changes` | 2 | tested |
| P2-11 | New volumes created without format fail chkdsk, or files change after an operation | Each Phase 2 operation runs on a VHDX with files and their hashes, then `chkdsk` must report no problems | `vhdx_create_format_label_letter`; `vhdx_shrink_and_extend_keep_files`; `vhdx_mbr_logicals_active_fat32` | 2 | tested |

## Phase 3 pre-mortem (raw moves, conversions)

Design note: a move copies the partition's data chunk by chunk (16 MiB) in the order that never overwrites data not yet copied. Before the first write, the BLAKE3 hash of every source chunk goes into the journal; a chunk whose destination overlaps its own source is staged in the journal first. Each chunk is checked against its hash before it is written, the journal records it after it is flushed, and the whole destination is read back and checked before the table points at it. While the data is in flight the partition carries a "move in progress" type that Windows doesn't mount.

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| P3-1 | A power cut in the middle of a move destroys data where source and destination overlap | Source hashes saved first; overlapping chunks staged in the journal before they are written; each chunk recorded after it is flushed, and redone from the source or the staged copy after a cut | `power_cuts_never_lose_data`; `interrupted_move_resumes_after_each_kind_of_cut`; `random_plans_survive_power_cuts` | 3 | tested |
| P3-2 | The program is killed mid-move (crash, Task Manager, a forced restart) | The next run finds the running plan in the journal and resumes from the last finished chunk; 200 real kills (SIGKILL on Linux, TerminateProcess on Windows) across repeated moves, each move checked byte for byte | `two_hundred_random_kills`; `killed_during_the_copy`; `killed_during_verify_or_final_table` | 3 | tested |
| P3-3 | After a crash, Windows mounts the half-moved volume and chkdsk "repairs" it into garbage | Before copying, the partition is taken offline and given a "move in progress" type (GPT GUID / MBR 0x7F) that Windows doesn't mount; the real type comes back only after the copy is verified | `move_partitions_both_ways`; `vhdx_move_ntfs_interrupted_and_resumed` | 3 | guarded |
| P3-4 | Something else writes to the source while a move is paused or after a crash | Every chunk is checked against its hash from before the move; a mismatch stops the move before that chunk is written, with a plain message | `changed_source_is_refused_before_writing` | 3 | tested |
| P3-5 | The disk stores something different from what was written (failing drive, driver bug) | Every destination chunk is read back and hash-checked; the table keeps pointing at the old place if one differs | `corrupt_write_is_caught_by_verify` | 3 | tested |
| P3-6 | The journal is damaged, so a resume would trust bad hashes | The hash list has its own hash; if it is missing or damaged the move refuses to resume and says why | `lost_hashes_stop_a_resume`; `hashes_roundtrip_and_torn` | 3 | tested |
| P3-7 | The moved volume's boot sector still names the old start (boot code and chkdsk use it) | Hidden sectors set in the NTFS and FAT boot sectors and their backups; exFAT's partition offset set and its boot checksum recomputed, backup region first | `ntfs_primary_and_backup_are_updated`; `fat32_primary_and_backup_are_updated`; `exfat_checksum_matches_mkfs_and_is_redone` | 3 | tested |
| P3-8 | A partition created or moved early in an Apply gets a new GUID or MBR slot when a later step rewrites the table, so Windows drops its letter or mount folder | Partitions are matched to the old table by where they are now; new primaries take slots before a new extended entry; letters are checked and given back at the end of an Apply | `new_gpt_partition_keeps_its_guid_across_steps`; `new_mbr_primary_comes_before_new_extended`; `move_partitions_both_ways` | 3 | tested |
| P3-9 | Converting MBR to GPT overwrites data at the end of the disk, or GPT to MBR leaves old GPT headers that a tool later trusts | Conversion is refused when a partition sits where the GPT table goes; after GPT to MBR, the old headers are zeroed once the MBR is written; more than 4 partitions can't go to MBR yet (refused with the reason) | `convert_mbr_to_gpt_and_back_keeps_data`; `convert_round_trip_keeps_partitions`; `convert_to_mbr_refuses_five_partitions`; `vhdx_convert_mbr_gpt_and_back_keeps_files` | 3 | tested |
| P3-10 | Converting or moving partitions on the disk Windows boots from leaves it unbootable | System and boot disks stay protected; conversion and moves run on data disks only. BIOS-to-UEFI conversion of a boot disk (what `mbr2gpt` does) needs PreOS and boot repair (Phases 4-5) | `protected_partitions_refuse_changes` | 3 | tested |
| P3-11 | A long move looks frozen | Three named phases (checking, moving, verifying) with per-chunk progress that never drops | `progress_reaches_100_and_never_drops` | 3 | tested |
| P3-12 | Moving the EBR chain writes outside the planned ranges (found by the property test) | Planned ranges include the EBR sector of every logical partition before and after each step | `random_plans_keep_untouched_partitions` | 3 | tested |
| P3-13 | Turning a primary into a logical partition (or back) makes an invalid MBR | Needs the MiB before it free for its EBR; logicals stay contiguous; primary count checked; an active partition can't become logical | `primary_to_logical_and_back`; `logical_to_primary_and_back`; `vhdx_logical_to_primary_keeps_files` | 3 | tested |
| P3-14 | The PC sleeps or shuts down during a long move (L9) | Planned: ShutdownBlockReasonCreate, SetThreadExecutionState and an AC-power check around Apply. Until then a cut-short move resumes from the journal | — | 3 | planned |
| P3-15 | A volume can't be locked and the user isn't told which program holds it (L14) | Planned: Restart Manager list of the programs, with an offer to close them or use PreOS | — | 3 | planned |
| P3-16 | Merging two partitions that both hold files | Not offered yet: it needs a file-level copier that keeps sparse files, streams, links and ACLs (L8). Split leaves the files in the first partition | — | 3 | planned |
| P3-17 | A power cut while an MBR's EBR chain is rewritten leaves a chain that can't be read, so a resume can't read the table (found by the property test in CI) | The journal keeps the disk signature and boot code; when the table can't be read, resume rebuilds it from the journalled layout and rewrites it | `random_plans_survive_power_cuts` | 3 | tested |
| P3-18 | After the parked table is written, Windows adds the volume back and mounts it in its own time, then refuses the move's writes inside it with "access denied" (found by the VHDX move test in CI) | While the volume is still locked, the move blanks its boot sector's jump and name at the old place (the bytes are journalled and written back at the new place), so no file system can mount it there again while Windows catches up with the parked table. No lock is held while Windows re-reads a table: holding it left CI runners stuck. A refused write stops the copy before anything lands; the executor waits for the volume, locks and dismounts it again and resumes the copy from the journal, up to 4 times, then stops with the move resumable. Passes on a memory disk and passed 14 VHDX CI runs; see P3-19 for the freeze that is still open | `move_locks_the_volume_again_when_a_write_is_refused`, `vhdx_move_ntfs_interrupted_and_resumed` | 3 | guarded |
| P3-19 | The VHDX move test (stopped half-way, then resumed) freezes the whole Windows CI machine: seen on about 4 of 45 runs overnight and on 6 of 7 once each VHDX test ran in its own step. No log survives; the step time limit doesn't fire | Not found yet. Needs a Hyper-V VM where the freeze can be watched and a memory dump taken | — | 3 | planned |

## Phase 4 pre-mortem (clone and Migrate OS)

Design note: a clone copies each partition to the same offset on an empty target, copying only what the file system marks in use (NTFS `$Bitmap`, the FAT32 FAT; anything else whole). Every chunk is hashed as it is read and read back from the target afterwards. The source is never written, so a clone that stops is simply started again. The target gets new disk and partition IDs. A live clone reads each mounted volume from a shadow copy.

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| P4-1 | The used-block map misses data, so the clone loses files | NTFS used clusters come from `$Bitmap` through the `ntfs` crate, plus everything outside the cluster area (boot sectors, the backup boot sector); FAT32 from the FAT; any other or unreadable file system is copied whole. Checked against `ntfsinfo` on an mkntfs image with files, and every nonzero sector must be inside the map | `ntfs_used_map_matches_ntfsinfo`; `fat32_used_map_follows_the_fat`; `vhdx_clone_offline_to_larger_disk` | 4 | tested |
| P4-2 | The target stores something different from the source | Every chunk's BLAKE3 hash is taken as it is read; the whole target is read back and checked; a mismatch stops with "don't use the target disk" | `a_bad_write_on_the_target_is_caught` | 4 | tested |
| P4-3 | Both disks carry the same GUIDs or MBR signature, so Windows takes one offline (L12) | The target gets a new disk GUID or signature and new partition GUIDs; the VHDX test checks both disks stay online with different GUIDs | `clone_to_a_larger_disk_keeps_data_and_gets_new_ids`; `vhdx_clone_offline_to_larger_disk` | 4 | tested |
| P4-4 | The target is too small, or has a different sector size, and that shows up only at the end (L10) | Checked before anything starts, with what to shrink and by how much; 512-byte and 4K-native disks are never mixed | `too_small_and_sector_mismatch_are_refused_up_front` | 4 | tested |
| P4-5 | A clone overwrites a target that still holds data | Only an empty target (no partitions) is accepted, and the guard confirms its identity before every write | `too_small_and_sector_mismatch_are_refused_up_front` | 4 | tested |
| P4-6 | Files change during a live clone, so the copy is inconsistent, or the user expects changes made after the snapshot (L6) | Every mounted volume is read from a VSS shadow copy taken at one moment. The VHDX test writes a file after the snapshot and checks it is not in the clone. Planned: the warning in the wizard and a final delta sync | `vhdx_clone_live_from_shadow_copies` | 4 | tested |
| P4-7 | An offline clone reads a volume while Windows still holds writes in its cache | The test flushes the source volumes first; the app must lock the source volumes (or use a snapshot) before an offline clone | `vhdx_clone_offline_to_larger_disk` | 4 | tested |
| P4-8 | The extra space on a larger target is wasted, or growing it breaks a recovery partition (L2) | The last NTFS data partition grows into the extra space with the file system's own extend; if a recovery partition follows Windows, nothing grows until it can be moved (Phase 3 move; `reagentc` re-registration still to do) | `last_data_partition_grows`; `same_places_new_ids` | 4 | tested |
| P4-9 | The cloned Windows gives its system volume another letter and doesn't start (new GUIDs) | `MountedDevices` `\DosDevices\C:` in the clone's offline SYSTEM hive is set to the new partition's GUID (or MBR signature and offset) | `mount_values_have_windows_layout`; `offline_hive_gets_the_clones_c_drive` | 4 | tested |
| P4-10 | The clone has no boot files, or Ferrodisk changes this PC's own firmware entries | `bcdboot` copies boot files to the clone's boot partition, without `/bcdclean` or `/addlast`; the boot order is set once with `{fwbootmgr} bootsequence` | `bcdboot_never_asks_to_rewrite_this_pcs_firmware` | 4 | guarded |
| P4-11 | INACCESSIBLE_BOOT_DEVICE because the target's storage driver isn't set to start at boot (L12) | Planned: read the clone's SYSTEM hive and check the target controller's driver Start value before offering it | — | 4 | planned |
| P4-12 | BitLocker on the source makes the clone unreadable or asks for the recovery key (L17) | Planned: suspend protection for one restart before a clone. Until then, BitLocker-locked volumes are refused as before | `protected_partitions_refuse_changes` | 4 | planned |
| P4-13 | The cloned Windows has never been seen to boot | Planned: a self-hosted runner with Hyper-V boots a cloned Windows VHDX. GitHub's hosted runners can't run Hyper-V guests | — | 4 | planned |

## Phase 5 pre-mortem (PreOS)

Design note: operations on the volume Windows runs from are queued in Windows as a job file (the plan, the disk's identity, a BLAKE3 hash of the file) and run by an agent inside WinPE, through the same executor and journal as in Windows. WinPE starts once through `bootsequence`, so the PC comes back to Windows even if the agent fails.

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| P5-1 | WinPE numbers disks differently, so the agent changes the wrong disk | The disk is found by model, serial, size and sector size, exactly once; zero or two matches stop the agent with a plain message | `disk_is_found_by_identity_not_number` | 5 | tested |
| P5-2 | The disk changed between queuing and the restart (another OS, a second tool) | The job carries the table fingerprint; a different table is refused unless this job's own journal shows it already started there | `disk_is_found_by_identity_not_number` | 5 | tested |
| P5-3 | A torn or edited job file runs something the user never saw | The file's first line holds a BLAKE3 hash of the rest; it is written to a temporary name and renamed into place | `job_file_round_trips_and_refuses_damage` | 5 | tested |
| P5-4 | A forced power-off in WinPE destroys the partition being moved | The agent runs the plan through the journalled executor; on the next start it resumes from the journal | `queued_move_of_the_system_partition_survives_a_forced_power_off`; `agent_runs_a_queued_move_and_resumes_after_a_kill` | 5 | tested |
| P5-5 | The Windows partition is changed while Windows runs, or PreOS mode leaks into Windows | The planner protects the running Windows partition; only the agent's layout lifts that one protection (BitLocker, hibernation and the rest stay), and only the guard in PreOS mode accepts the system disk | `the_system_partition_is_changed_only_in_preos_mode` | 5 | tested |
| P5-6 | Progress in WinPE jumps backwards or sits silent for hours (L13) | One line a second: step, phase, a percentage that never drops, speed, time left, and a "still working" note after 30 s without progress; every step is logged to the result file | `lines_read_plainly`; `progress_reaches_100_and_never_drops` | 5 | tested |
| P5-7 | The PC is left stuck in WinPE after the job | The agent entry is started with `bootsequence` (next start only), never made the default; the entries are removed afterwards | `one_time_boot_never_changes_the_default` | 5 | guarded |
| P5-8 | The WinPE image is built wrong, or needs tools that aren't there | Media steps follow the ADK's own tools (copype, DISM, MakeWinPEMedia); the ADK and its WinPE add-on are found before offering it. Building media hasn't run yet: GitHub's runners don't have the WinPE add-on | `steps_end_with_the_media_and_commit_the_image` | 5 | guarded |
| P5-9 | A queued move doesn't complete in a real WinPE boot, or after a forced power-off there | Planned: a Hyper-V VM boots the built media and runs a queued move, with a forced power-off. Needs a self-hosted runner | — | 5 | planned |
| P5-10 | Windows To Go | Not started | — | 5 | planned |
| P5-11 | A power cut after the agent finished the job but before Windows started: on the next start the table no longer matches the job, so the agent refused it as changed and reported a failure (found by the VHDX agent test in CI) | The agent reads the newest finished plan from its journal; when it is this job on this disk it reports the job done and writes nothing | `queued_move_of_the_system_partition_survives_a_forced_power_off`, `agent_runs_a_queued_move_and_resumes_after_a_kill` | 5 | tested |

## Phase 6 pre-mortem (health)

Design note: health checks only read. SMART comes from the drive's own data (NVMe health log, ATA attributes and thresholds) and is turned into Good / Warning / Bad with a plain reason for each. The surface test reads every sector, narrowing a failed read down to the exact sectors, and stops at a time limit with a partial map.

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| P6-1 | A failing drive is shown as healthy, or a healthy one as failing | Status follows the drive's own failure thresholds and critical-warning bits; reallocated, pending and uncorrectable counts give a warning with the number; cable CRC errors are named as a cable problem | `healthy_ata_drive`; `pending_sectors_warn_and_threshold_fails`; `nvme_log_fields` | 6 | tested |
| P6-2 | A disk without SMART (virtual, many USB bridges) errors out or shows nonsense | Both queries fall back to "not available" | `health_and_surface_scan_on_a_vhdx` | 6 | guarded |
| P6-3 | A surface test stops at the first bad sector, or its map is vague | Failed reads are split in half until single sectors are found; neighbouring bad sectors are merged into ranges | `finds_exact_bad_sectors` | 6 | tested |
| P6-4 | The surface test sits at 99% for hours (L15) | A time limit stops it with what it has checked, marked partial; progress follows bytes read | `stops_at_the_time_limit_with_what_it_has` | 6 | tested |
| P6-5 | A health check or benchmark writes to the disk | Health, surface test and benchmark only read (they never take a write token) | `bench_reads_and_reports_positive_speeds` | 6 | tested |
| P6-6 | Secure erase wipes the wrong drive or bricks it mid-erase | Not offered yet; it needs ATA Security / NVMe Sanitize support on real hardware and a frozen-state check. The existing wipe (Phase 2) covers partitions | — | 6 | planned |

## Phase 7 pre-mortem (recovery)

Design note: scanning only reads. A found partition goes back through the planner, queue and guard as a table entry at exactly its old place, without clearing or formatting anything. Recovered files go to a different disk.

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| P7-1 | A lost partition at an old, unaligned place is missed | The deep scan looks at every sector (read in large chunks); the quick scan at MiB boundaries and sector 63 | `deep_scan_finds_a_partition_with_no_table_entry` | 7 | tested |
| P7-2 | A partition whose first sector was overwritten can't be found | NTFS keeps a backup boot sector at its end; the scan opens the MFT through that copy before reporting the start | `found_from_the_backup_when_the_first_sector_is_wiped` | 7 | tested |
| P7-3 | Restoring a partition clears or formats it, destroying what was being saved | `Restore` writes only the table entry, at the exact old place (unaligned allowed); the executor never formats or clears it | `restoring_puts_the_entry_back_and_leaves_the_data` | 7 | tested |
| P7-4 | Recovered files are written onto the disk being recovered, overwriting what is still to be found | A destination on the same disk (or an unknown one) is refused | `destination_must_be_another_disk` | 7 | tested |
| P7-5 | A deleted file is listed but its data is wrong | Data is read from the deleted record's own data runs; the list says when its clusters may have been reused (planned: check them against `$Bitmap`) | `a_deleted_file_is_listed_and_its_data_comes_back` | 7 | tested |
| P7-6 | A scan sits at 99% for hours (L15) | Time limit with partial results, marked partial | `stops_at_the_time_limit_with_what_it_has` | 7 | tested |
| P7-7 | Carving makes up files from fragments | Only whole files from header to end marker within a size limit are carved; fragmented files aren't | `finds_each_kind_on_cluster_boundaries` | 7 | tested |
| P7-8 | A partition found only from its backup is restored with a broken first sector | Planned: copy the backup boot sector to the start as part of the restore. Until then the scan says the first sector is damaged | — | 7 | planned |

## Phase 8 pre-mortem (free-up-space tools)

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| P8-1 | The space analyser counts space twice or never finishes (symbolic links, junctions) | Links and reparse points are not followed; unreadable folders are listed with the reason | `walk_counts_sizes_and_largest` | 8 | tested |
| P8-2 | Two different files are shown as duplicates, and the user deletes the only copy | Grouped by size, then the hash of the first 64 KiB, then the hash of the whole file; files that differ only at the end are kept apart | `same_content_grouped_same_size_different_content_not` | 8 | tested |
| P8-3 | The junk cleaner deletes something the user didn't pick, or a file a program is still using | Preview first; only ticked files are deleted, each re-checked to be inside a temp folder and unchanged for a while; files in use are skipped and reported | `preview_then_clean_only_what_was_ticked` | 8 | tested |
| P8-4 | Moving an app or folder breaks it (L7, L8) | Planned: copier that keeps sparse files, streams, hard links, reparse points and ACLs, never copies root-folder attributes, then a junction and known-folder update. Not built | — | 8 | planned |
| P8-5 | NTFS to FAT32, dynamic to basic | Not offered: no safe in-place conversion is built. The planner refuses dynamic disks (P2-10) | — | 8 | planned |

## Phase 9 pre-mortem (command line, logs, release)

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| P9-1 | The command line writes where the window wouldn't (a second, weaker path) | `plan --apply` goes through the same planner, queue, guard, journal and executor; without `--apply` nothing is written | `plan_shows_then_applies_a_move_on_a_harness_image`; `apply_outside_the_harness_is_refused` | 9 | tested |
| P9-2 | There is no record of what happened when something goes wrong | `--log FILE` keeps every step the executor logs, appended | `plan_shows_then_applies_a_move_on_a_harness_image` | 9 | tested |
| P9-3 | A user believes an unsupported operation is supported | The user guide lists what isn't supported; the planner refuses those operations with a reason | — | 9 | planned |
| P9-4 | An unsigned or broken installer | Release steps are written down (docs/RELEASE.md) but not run: no certificate yet | — | 9 | planned |

