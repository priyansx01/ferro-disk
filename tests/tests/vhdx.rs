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
