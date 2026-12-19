# Failure modes

Every known way a partition manager loses data, hangs, confuses the user or leaves a machine unbootable, each mapped to a guard in code and a test that proves it. Update this file in every phase: the pre-mortem adds rows before any code is written, and a lint test (Phase 0) fails if a named test does not exist.

Status: **planned** (no code yet), **guarded** (code exists), **tested** (test passes in CI).

## Lessons from existing tools

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| L1 | Stale disk info: tool kept using data from before a Storage Space was deleted and refused to clone | Re-enumerate all disks before planning and again right before Apply; `CM_Register_Notification` refreshes the model; plans carry the snapshot generation and are rejected if it changed | `apply_rejects_stale_snapshot`; `device_change_triggers_refresh` (VHDX attach/detach) | 1, 2 | planned |
| L2 | Size silently capped by the recovery partition right after C: | Simulator returns every size limit with a reason; planner offers "move recovery partition to end" and re-registers WinRE with `reagentc` | `resize_limit_has_reason`; `recovery_move_reregisters_winre` (VHDX with WinRE layout) | 2, 3 | planned |
| L3 | Looked frozen during a long single-core analysis | Progress model with named phases, done/total, speed, ETA and a 500 ms heartbeat; analysis split across threads | `progress_heartbeat_never_stalls`; `analysis_uses_multiple_threads` | 1, 3 | planned |
| L4 | Non-bootable target (Storage Spaces virtual disk) offered for Migrate OS | Detection flags for Storage Spaces, dynamic, USB bridge, BitLocker, RAID/VMD; migrate wizard filters targets and shows each reason | `migrate_rejects_storage_space_target`; `detect_flags_from_fixtures` | 1, 4 | planned |
| L5 | Confusing "Create As: E:" during migration | Wizard text explains the temporary letter and that the clone is C: once Windows starts from it; all strings in one table | `migrate_summary_mentions_final_letter` (string snapshot) | 4 | planned |
| L6 | Changes after the VSS snapshot lost | Wizard warns; offers a final delta sync or doing the copy in PreOS | `delta_sync_copies_post_snapshot_writes` (VHDX) | 4 | planned |
| L7 | Hidden dependencies broke after deleting a volume (known folders, TEMP, PATH, services, junctions) | Dependency scan before delete, wipe or letter change: known folders, env vars, PATH, services, scheduled tasks, junctions/symlinks, page/hiber files, WSL/Docker, installed apps; "this will break" list with fixes | `dependency_scan_finds_known_folder`, `..._service`, `..._junction`, `..._path_entry` | 2 | planned |
| L8 | File-level copy expanded sparse files and made the target folder hidden/system | File copier preserves sparse ranges, ADS, hard links, reparse points, ACLs, timestamps; never copies root-directory attributes | `file_copy_preserves_sparse`, `..._ads`, `..._hardlinks`, `..._reparse`, `..._acl`; `root_attributes_not_copied` | 4, 8 | planned |
| L9 | Long copy stopped by a restart | Every long job journalled and resumable; `ShutdownBlockReasonCreate`, `SetThreadExecutionState`; refuse to start on battery | `long_job_requires_ac` (mocked power); `kill_and_resume_*` (Phase 3 harness) | 3 | planned |
| L10 | Paywall at the last step | Preflight checks every requirement (edition, space, power, locks, target validity) before a wizard starts | `wizard_preflight_runs_before_first_page` | 2, 4 | planned |
| L11 | Too many manual steps to move Windows | One "Move Windows to a new disk" wizard including UEFI boot order (`bcdedit {fwbootmgr}` / BootNext) | `migrate_wizard_end_to_end` (Hyper-V boot test) | 4 | planned |
| L12 | Cloned disk won't boot (boot order, controller driver, duplicate disk IDs) | Set boot order; check storage driver is boot-start in the cloned SYSTEM hive; regenerate disk signature and GUIDs; run bcdboot; offer boot repair | `clone_regenerates_ids`; `clone_checks_boot_start_driver`; `clone_boots_in_hyperv` | 4 | planned |
| L13 | PreOS progress jumped backwards or sat for hours | Progress clamped to be monotonic per job; per-phase reporting; log file always written | `progress_never_decreases` (proptest over phase updates) | 2, 5 | planned |
| L14 | "Can't lock the partition" with no explanation | Restart Manager lists holding apps; offer close or PreOS, plain-language message | `lock_failure_lists_holders` (test process holds a handle on VHDX volume) | 3 | planned |
| L15 | Recovery scan stuck at 99% | Progress counts real work units; each step time-boxed; partial results reported | `scan_time_box_returns_partial_results` | 7 | planned |
| L16 | Users told to back up first | Built-in backup to another disk offered before risky operations | `risky_op_offers_backup`; `backup_restore_roundtrip` (VHDX) | 3, 4 | planned |
| L17 | Encrypted or hibernated volumes corrupted | Suspend BitLocker for one reboot before clone; refuse to modify hibernated or Fast Startup volumes | `guard_refuses_hibernated_volume`; `guard_refuses_fast_startup_volume`; `clone_suspends_bitlocker_once` | 1, 2, 4 | planned |
| L18 | Slow SSD after cloning (misaligned partitions) | Planner aligns every start and size to 1 MiB; simulator invariant | `planner_always_aligns_1mib` (proptest) | 2 | planned |

## Golden-rule guards

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| G1 | Development write hits a physical disk | Physical path compiled only with `cfg(not(debug_assertions))` + `physical-writes` | `debug_build_has_no_physical_path` (trybuild compile-fail) | 0 | planned |
| G2 | Wrong physical disk selected | User types the model name; token stores serial, size, sector sizes, table hash; re-checked on open | `token_rejects_identity_change`; `confirmation_must_match_model` | 0 | planned |
| G3 | System or boot disk modified live | Guard refuses unless the token was issued in the PreOS agent | `guard_refuses_system_disk_outside_preos` | 0 | planned |
| G4 | Write outside planned ranges | `SafeWriter` range fence; hard error, logged with plan id | `write_outside_extent_is_error` | 0 | planned |
| G5 | Apply runs a plan the user never saw | Only queue contents are executed; plan hash shown and checked | `apply_executes_only_queued_plan` | 2 | planned |
| G6 | Crash mid-move loses data | Journal A/B slots, write-through, chunk saved before overlapping write | `kill_and_resume_*`; `torn_journal_write_recovers` | 3 | planned |
| G7 | Copy silently corrupt | BLAKE3 per 1 MiB block of source and destination before releasing old extents | `copy_verify_detects_flipped_bit` | 3 | planned |
| G8 | Unsupported disk modified | Refuse locked BitLocker, dynamic, Storage Spaces, RAID/VMD with reasons | `guard_refusals_have_reasons` | 0, 1 | planned |
| G9 | Recovery writes over the data being recovered | Output path must be on a different physical disk | `recovery_refuses_same_disk_output` | 7 | planned |

## Phase 0 pre-mortem

| # | Failure | Guard | Test | Phase | Status |
| --- | --- | --- | --- | --- | --- |
| P0-1 | Harness writes to a real disk after disk numbers shift | Address disks only by the path `GetVirtualDiskPhysicalPath` returns for the attached handle, never by number | `harness_handle_survives_disk_renumbering` | 0 | planned |
| P0-2 | Bus-type check fooled by an odd device | Allow-list: only `BusTypeFileBackedVirtual`, and the VHDX file must sit in the harness temp folder | `guard_virtual_requires_file_backed_and_temp_path` | 0 | planned |
| P0-3 | Leftover attached VHDX confuses later tests | RAII handle detaches on drop; `xtask vhdx cleanup` at start and end of CI | `vhdx_detaches_on_panic` | 0 | planned |
| P0-4 | Manifest misses corruption | BLAKE3 per file and per 1 MiB partition block | `manifest_detects_flipped_bit` | 0 | planned |
| P0-5 | CI cannot attach VHDX | Day-one spike on `windows-latest`; self-hosted runner if it fails | CI job `vhdx-spike` | 0 | planned |
| P0-6 | Harness or app not elevated | Elevation check first with a clear message; `requireAdministrator` manifest | `not_elevated_message` | 0 | planned |
| P0-7 | GPUI minor release breaks build | `gpui =0.3.0`, `gpui-kit =1.0.0`, committed `Cargo.lock` | CI build | 0 | planned |
| P0-8 | This file drifts from the code | Lint test parses this file and checks each named test exists | `failure_modes_tests_exist` | 0 | planned |
