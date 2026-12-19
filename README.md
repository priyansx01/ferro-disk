# Ferrodisk

Ferrodisk is a Windows 10/11 disk and partition manager written in Rust, with a GPU-accelerated desktop UI built on [GPUI](https://github.com/zed-industries/zed). It aims at the scope of commercial partition managers: create, resize, move and merge partitions, MBR↔GPT conversion, disk clone and OS migration, recovery, wiping and health checks.

> **Status:** early development. Nothing here is ready to use on real disks; development builds can't write to one at all. See [PROGRESS.md](PROGRESS.md) for what is built and tested.

## Golden rule: never lose user data

Ferrodisk writes raw sectors, so a bug can destroy data. These rules override everything else:

1. During development, destructive operations run **only against VHDX files** created and attached by the test harness. Never against a physical disk.
2. One type in `core`, `SafeWriter`, is the only way to write a sector. It needs a token from the safety guard.
3. Writing to a physical disk needs a release build with the `physical-writes` feature, the user typing the disk's model name, and the disk not being the running system or boot disk (unless in PreOS mode).
4. Every operation is planned, simulated on an in-memory model, shown in a **pending queue**, and executed only on **Apply**.
5. In-place moves keep an **on-disk journal** and resume after a crash or power loss.
6. Every copy, clone and move is **verified with BLAKE3 block hashes** before old data is released.
7. Locked BitLocker volumes, dynamic disks, Storage Spaces and hibernated or Fast Startup volumes are refused, with the reason shown in the UI.

Every known way these tools have lost data or confused users is tracked in [FAILURE-MODES.md](FAILURE-MODES.md), each mapped to a guard or a test.

## Workspace layout

```
ferrodisk/
  crates/
    core/      disk model, planner, simulator, pending queue, journal, safety guard   (platform-free)
    pt/        GPT + MBR read/write/validate, conversion, alignment math              (platform-free)
    fs/        NTFS/FAT32/exFAT boot sectors, FAT32 resize, read-only NTFS            (platform-free)
    win/       Windows back end: enumeration, IOCTLs, WMI, VSS, VHDX, BCD, hives      (only crate with unsafe)
    clone/     disk/partition clone, OS migration, boot repair
    recovery/  lost-partition scan, deleted-file recovery
    health/    SMART (ATA + NVMe), surface test, benchmark, secure erase
    tools/     space analyzer, duplicates, junk cleaner, folder mover, BitLocker, VHD manager
    preos/     WinPE agent and boot-media builder
    cli/       `ferrodisk` command line
    gui/       GPUI desktop app
  xtask/       create/attach test VHDX, build WinPE image, package
  tests/       integration tests on VHDX
```

A crate may depend on any layer below it, never above: apps (`gui`, `cli`, `preos`) → features (`clone`, `recovery`, `health`, `tools`) → `win` → `core`, `pt`, `fs`. `core` defines the disk I/O traits and `win` implements them, so the platform-free crates build and test on Linux.

## Planned stack

| Area | Choice |
| --- | --- |
| Language | Rust stable, Cargo workspace, Windows 10/11 x64 |
| GUI | `gpui` 0.3.0 + `gpui-kit` 1.0.0 (Longbridge; includes `gpui-component`), pinned exactly |
| Windows APIs | `windows` crate (0.62 to match gpui), `wmi` |
| Partition tables | `gpt`, `mbrman`, with our own CRC validation |
| File systems | `ntfs` (read-only), `fatfs`; NTFS resize through `FSCTL_SHRINK_VOLUME` / `FSCTL_EXTEND_VOLUME` |
| CLI, logs, errors | `clap`, `tracing`, `thiserror` + `anyhow` |
| Hashing, tests | `blake3`, built-in tests, `proptest` |
| Installer | `cargo-wix` (MSI), `requireAdministrator` manifest |

Versions were checked on crates.io on 19 December 2026.

## Building

The toolchain is pinned in `rust-toolchain.toml` (Rust 1.100.1); `rustup` installs it on first build.

```powershell
# Any OS: the platform-free crates build and test anywhere
cargo build
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Elevated PowerShell on Windows 10/11: the VHDX test harness
cargo xtask vhdx create --name t1 --size 1GiB
cargo xtask vhdx attach --name t1
cargo xtask vhdx partition --name t1     # GPT + NTFS, mounted at target\ferrodisk-harness\mnt\t1
cargo xtask vhdx fill --name t1 --files 1000
cargo xtask vhdx verify --name t1
cargo xtask vhdx detach --name t1
cargo xtask vhdx delete --name t1
cargo xtask vhdx roundtrip               # all of the above, twice, as one check
cargo xtask vhdx cleanup                 # detach and delete every test disk

# VHDX integration tests (they attach disks, so they're opt-in)
cargo test -p ferrodisk-tests --test vhdx -- --ignored --test-threads=1
```

Test disks live in `target\ferrodisk-harness` (or `%FERRODISK_HARNESS%`, which must also be a folder named `ferrodisk-harness`). That folder is the only place a development build's safety guard allows writes.

## Contributing

Work happens in phases (see [PROGRESS.md](PROGRESS.md) and [docs/MILESTONES.md](docs/MILESTONES.md)). Each phase starts with a pre-mortem added to FAILURE-MODES.md, and ends only when build, clippy and tests are green.

## Decisions still open

- **Licence:** not chosen yet, so the repository has no licence file. That is the owner's call.
- **Repository visibility and name:** left as they are.

## Defaults that can be changed

- **Journal location** (for crash-safe moves, Phase 3): a file under `%ProgramData%\Ferrodisk\journal\` on a volume the operation doesn't touch. If every volume is touched, the operation is refused with a reason until PreOS support (Phase 5) offers another place.
