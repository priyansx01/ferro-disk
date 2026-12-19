//! VHDX integration tests. Windows only, elevated, and `#[ignore]`d so a
//! plain `cargo test` never attaches disks; CI's `vhdx` job runs them with
//! `cargo test -p ferrodisk-tests --test vhdx -- --ignored --test-threads=1`.
#![cfg(windows)]

use ferrodisk_core::identity::DiskKind;
use ferrodisk_core::units::MIB;
use ferrodisk_win::query;
use ferrodisk_win::raw::RawDisk;
use ferrodisk_win::vhdx::VirtualDisk;
use xtask::{harness_dir, vhdx_path, win};

fn fresh(name: &str, size: u64) -> std::path::PathBuf {
    let dir = harness_dir().unwrap();
    let _ = win::detach(&dir, name);
    win::delete(&dir, name).unwrap();
    win::create(&dir, name, size, 512).unwrap()
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn vhdx_roundtrip_1000_files() {
    let dir = harness_dir().unwrap();
    win::roundtrip(&dir, "it-roundtrip", 1024 * MIB, 1000, 256 * MIB).unwrap();
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn vhdx_detaches_on_panic() {
    let path = fresh("it-panic", 64 * MIB);
    let (tx, rx) = std::sync::mpsc::channel();
    let p2 = path.clone();
    let r = std::thread::spawn(move || {
        let mut vd = VirtualDisk::open(&p2).unwrap();
        vd.attach(false).unwrap();
        tx.send(vd.physical_path().unwrap()).unwrap();
        panic!("simulated crash while a test disk is attached");
    })
    .join();
    assert!(r.is_err());
    let phys = rx.recv().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
    // The disk is gone, or the number now belongs to some other disk.
    match query::identify(&phys) {
        Err(_) => {}
        Ok(rep) => assert!(
            !matches!(rep.identity.kind, DiskKind::Virtual { ref backing_file } if backing_file.ends_with("it-panic.vhdx")),
            "the VHDX is still attached after the panic"
        ),
    }
    win::delete(&harness_dir().unwrap(), "it-panic").unwrap();
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn harness_handle_survives_disk_renumbering() {
    let a = fresh("it-renum-a", 64 * MIB);
    let b = fresh("it-renum-b", 64 * MIB);
    let mut va = VirtualDisk::open(&a).unwrap();
    va.attach(false).unwrap();
    let mut vb = VirtualDisk::open(&b).unwrap();
    vb.attach(false).unwrap();
    let before = vb.physical_path().unwrap();
    va.detach().unwrap();
    drop(va);
    // Always ask the handle; then check the disk behind the answer really is
    // backed by b's file.
    let now = vb.physical_path().unwrap();
    let rep = query::identify(&now).unwrap();
    match rep.identity.kind {
        DiskKind::Virtual { backing_file } => {
            assert!(backing_file.ends_with("it-renum-b.vhdx"), "{backing_file:?}")
        }
        k => panic!("expected a virtual disk, got {k:?} (path was {before}, now {now})"),
    }
    drop(vb);
    let dir = harness_dir().unwrap();
    win::delete(&dir, "it-renum-a").unwrap();
    win::delete(&dir, "it-renum-b").unwrap();
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn harness_vhdx_is_identified_as_virtual_in_harness() {
    let path = fresh("it-ident", 64 * MIB);
    let mut vd = VirtualDisk::open(&path).unwrap();
    vd.attach(false).unwrap();
    let phys = vd.physical_path().unwrap();
    let rep = query::identify(&phys).unwrap();
    assert!(
        matches!(rep.identity.kind, DiskKind::Virtual { .. }),
        "{:?}",
        rep.identity.kind
    );
    assert!(!rep.identity.flags.system);
    assert_eq!(rep.identity.size_bytes, 64 * MIB);
    let g = ferrodisk_core::guard::Guard::new(ferrodisk_core::guard::Mode::Normal);
    let ext = [ferrodisk_core::guard::Extent::new(0, MIB)];
    let token = g.authorize(&rep.identity, &ext, "it").unwrap();
    let disk = RawDisk::open_write(&phys, &token).unwrap();
    let mut w = ferrodisk_core::guard::SafeWriter::open(disk, token, &rep.identity).unwrap();
    w.write_at(0, &[0xA5; 512]).unwrap();
    assert!(w.write_at(MIB, &[0; 512]).is_err());
    drop(w.finish().unwrap());
    let mut r = RawDisk::open_read(&phys).unwrap();
    let mut buf = [0u8; 512];
    use ferrodisk_core::io::BlockDevice;
    r.read_at(0, &mut buf).unwrap();
    assert_eq!(buf, [0xA5; 512]);
    drop(r);
    drop(vd);
    win::delete(&harness_dir().unwrap(), "it-ident").unwrap();
    let _ = vhdx_path;
}

#[test]
#[ignore = "needs an elevated Windows session"]
fn not_elevated_message() {
    assert!(ferrodisk_win::elevation::NOT_ELEVATED_MESSAGE.contains("administrator"));
    assert!(
        ferrodisk_win::elevation::is_elevated().unwrap(),
        "CI runs elevated"
    );
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn device_change_triggers_refresh() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let path = fresh("it-devchange", 64 * MIB);
    let seen = Arc::new(AtomicBool::new(false));
    let flag = seen.clone();
    let _w =
        ferrodisk_win::devwatch::DeviceWatcher::start(move || flag.store(true, Ordering::SeqCst)).unwrap();
    let mut vd = VirtualDisk::open(&path).unwrap();
    vd.attach(false).unwrap();
    let start = std::time::Instant::now();
    while !seen.load(Ordering::SeqCst) && start.elapsed() < std::time::Duration::from_secs(15) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        seen.load(Ordering::SeqCst),
        "no device-change notification after attaching a VHDX"
    );
    drop(vd);
    win::delete(&harness_dir().unwrap(), "it-devchange").unwrap();
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn read_handle_cannot_write() {
    use ferrodisk_core::guard::{Extent, Guard, Mode, SafeWriter};
    let path = fresh("it-readonly", 64 * MIB);
    let mut vd = VirtualDisk::open(&path).unwrap();
    vd.attach(false).unwrap();
    let phys = vd.physical_path().unwrap();
    let rep = query::identify(&phys).unwrap();
    let token = Guard::new(Mode::Normal)
        .authorize(&rep.identity, &[Extent::new(0, MIB)], "it")
        .unwrap();
    // Even with a token, a handle opened by the read-only path can't write.
    let disk = RawDisk::open_read(&phys).unwrap();
    let mut w = SafeWriter::open(disk, token, &rep.identity).unwrap();
    assert!(w.write_at(0, &[1u8; 512]).is_err());
    drop(w);
    drop(vd);
    win::delete(&harness_dir().unwrap(), "it-readonly").unwrap();
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn inventory_lists_harness_vhdx() {
    let dir = harness_dir().unwrap();
    let name = "it-inventory";
    let _ = win::detach(&dir, name);
    win::delete(&dir, name).unwrap();
    win::create(&dir, name, 256 * MIB, 512).unwrap();
    let phys = win::attach(&dir, name).unwrap();
    let mount = win::partition(&dir, name).unwrap();
    std::fs::write(mount.join("hello.txt"), vec![7u8; 3 * MIB as usize]).unwrap();
    let snap = ferrodisk_win::inventory::snapshot(1);
    let d = snap
        .disks
        .iter()
        .find(|d| d.path.eq_ignore_ascii_case(&phys))
        .unwrap_or_else(|| panic!("{phys} not listed; errors: {:?}", snap.errors));
    assert_eq!(d.style, ferrodisk_core::model::TableStyle::Gpt);
    assert_eq!(d.partitions.len(), 1);
    let p = &d.partitions[0];
    assert_eq!(p.fs, "NTFS");
    assert_eq!(p.label, "FDTEST");
    assert!(p.used_bytes.unwrap() >= 3 * MIB, "{p:?}");
    assert!(!d.flags.system && !d.flags.boot);
    // The system disk is flagged.
    assert!(
        snap.disks.iter().any(|d| d.flags.system),
        "no disk flagged as the Windows disk"
    );
    win::detach(&dir, name).unwrap();
    win::delete(&dir, name).unwrap();
}

#[test]
#[ignore = "needs an elevated Windows session"]
fn inventory_matches_get_partition() {
    // Stand-in for "matches Disk Management": compare every partition's
    // offset and size with what Windows' own Get-Partition reports.
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "@(Get-Partition | Where-Object { $_.MbrType -ne 5 -and $_.MbrType -ne 15 } | Select-Object DiskNumber,Offset,Size) | ConvertTo-Json -Compress",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut windows: Vec<(u64, u64, u64)> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["DiskNumber"].as_u64().unwrap(),
                p["Offset"].as_u64().unwrap(),
                p["Size"].as_u64().unwrap(),
            )
        })
        .collect();
    let snap = ferrodisk_win::inventory::snapshot(1);
    assert!(snap.errors.is_empty(), "{:?}", snap.errors);
    let mut ours: Vec<(u64, u64, u64)> = snap
        .disks
        .iter()
        .flat_map(|d| {
            d.partitions
                .iter()
                .map(move |p| (d.number as u64, p.start, p.len))
        })
        .collect();
    windows.sort();
    ours.sort();
    assert_eq!(ours, windows);
}

#[test]
#[ignore = "needs a Windows session"]
fn dependency_scan_reads_this_pc() {
    // On any Windows machine, the Windows folder's drive is referenced by
    // PATH and by services.
    let refs = ferrodisk_win::deps::gather();
    let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let letter = sys.chars().next().unwrap();
    let hit = ferrodisk_core::deps::affected(&refs, letter);
    assert!(
        hit.iter()
            .any(|r| r.kind == ferrodisk_core::deps::Kind::PathEntry),
        "{hit:?}"
    );
    assert!(
        hit.iter().any(|r| r.kind == ferrodisk_core::deps::Kind::Service),
        "{hit:?}"
    );
}

#[test]
#[ignore = "attaches VHDX files; run elevated on Windows with --ignored"]
fn health_and_surface_scan_on_a_vhdx() {
    use ferrodisk_core::progress::{Phase, Progress};
    let dir = harness_dir().unwrap();
    let name = "health";
    let _ = win::detach(&dir, name);
    win::delete(&dir, name).unwrap();
    win::create(&dir, name, 64 * MIB, 512).unwrap();
    let phys = win::attach(&dir, name).unwrap();
    // A virtual disk has no SMART: that must read as "not available".
    assert_eq!(ferrodisk_win::smart::health(&phys).unwrap(), None);
    // The runner's own system disk: whatever it answers must parse.
    eprintln!(
        "disk 0 health: {:?}",
        ferrodisk_win::smart::health(r"\\.\PhysicalDrive0")
    );
    let mut raw = ferrodisk_win::raw::RawDisk::open_read(&phys).unwrap();
    let p = std::sync::Mutex::new(Progress::new(vec![Phase {
        name: "Reading every sector".into(),
        weight: 1.0,
    }]));
    let r = ferrodisk_health::surface::scan(&mut raw, 4 * MIB, std::time::Duration::from_secs(60), &p);
    assert!(r.bad.is_empty() && !r.partial && r.checked == 64 * MIB, "{r:?}");
    let b = ferrodisk_health::bench::read_bench(&mut raw, 32 * MIB, 500).unwrap();
    eprintln!("VHDX read speed: {b:?}");
    drop(raw);
    let _ = win::detach(&dir, name);
    let _ = win::delete(&dir, name);
}
