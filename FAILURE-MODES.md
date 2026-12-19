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
| P2-6 | Windows keeps using the old partition size after a resize | NTFS shrinks first while mounted; the volume is dismounted while its entry changes; extend checks Windows sees the new length before growing the file system | `vhdx_shrink_and_extend_keep_files` | 2 | guarded |
| P2-7 | A crash in the middle of Apply goes unnoticed | The journal records each operation before and after it runs (two slots, hashed, synced); an interrupted Apply leaves "running, operation N" for the next start to report | `interrupted_apply_is_journalled`; `torn_journal_write_recovers` | 2 | tested |
| P2-8 | An old file system's signature resurfaces inside a new partition | The first MiB of every new partition is cleared before the table points at it | `simple_operations_apply_and_keep_other_data` | 2 | tested |
| P2-9 | Partitions an older tool left unaligned make the whole disk unplannable | Existing partitions are accepted as they are while the plan doesn't move or resize them | `existing_unaligned_partitions_are_kept` | 2 | tested |
| P2-10 | A locked, hibernated, Windows or dynamic partition is changed | Such partitions (and damaged, dynamic, Storage Spaces, RAID, read-only or offline disks) carry a reason the simulator returns for every operation on them | `protected_partitions_refuse_changes` | 2 | tested |
| P2-11 | New volumes created without format fail chkdsk, or files change after an operation | Each Phase 2 operation runs on a VHDX with files and their hashes, then `chkdsk` must report no problems | `vhdx_create_format_label_letter`; `vhdx_shrink_and_extend_keep_files`; `vhdx_mbr_logicals_active_fat32` | 2 | guarded |
