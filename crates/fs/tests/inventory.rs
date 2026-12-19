//! Inventory rules on a real image: GPT by sfdisk, FAT32 by mkfs.vfat, NTFS
//! by mkntfs, exFAT by mkfs.exfat (see fixtures/make_fixtures.sh).

use ferrodisk_core::io::MemDisk;
use ferrodisk_core::model::{BitLocker, Role, TableStyle};
use ferrodisk_fs::boot::{FsKind, probe_device};
use ferrodisk_fs::inventory::{OsDisk, OsVolume, describe};

const MIB: u64 = 1 << 20;

fn disk() -> MemDisk {
    MemDisk::from_fixture(include_bytes!("fixtures/gpt-mixed.fdfx")).unwrap()
}

fn os() -> OsDisk {
    OsDisk {
        number: 3,
        path: r"\\.\PhysicalDrive3".into(),
        model: "Test Disk".into(),
        bus: "SATA".into(),
        ..Default::default()
    }
}

#[test]
fn real_boot_sectors_are_recognised() {
    let mut d = disk();
    let esp = probe_device(&mut d, 2048 * 512).unwrap();
    assert_eq!(esp.kind, FsKind::Fat32);
    assert_eq!(esp.serial, Some(0x1234ABCD));
    assert_eq!(esp.label.as_deref(), Some("FDESP"));
    assert_eq!(esp.size_bytes, Some(32 * MIB));
    let ntfs = probe_device(&mut d, 100352 * 512).unwrap();
    assert_eq!(ntfs.kind, FsKind::Ntfs);
    assert_eq!(ntfs.cluster_size, Some(4096));
    assert_eq!(ntfs.size_bytes, Some(20 * MIB));
    let exfat = probe_device(&mut d, 141312 * 512).unwrap();
    assert_eq!(exfat.kind, FsKind::ExFat);
    assert_eq!(exfat.size_bytes, Some(12 * MIB));
    let msr = probe_device(&mut d, 67584 * 512).unwrap();
    assert_eq!(msr.kind, FsKind::Empty);
}

#[test]
fn inventory_of_a_windows_like_disk() {
    let mut d = disk();
    let mut os = os();
    os.volumes = vec![OsVolume {
        offset: 100352 * 512,
        mounts: vec!["D:\\".into()],
        fs: "NTFS".into(),
        label: "Data".into(),
        total: Some(20 * MIB),
        free: Some(15 * MIB),
        ..Default::default()
    }];
    let info = describe(&mut d, &os);
    assert_eq!(info.style, TableStyle::Gpt);
    let roles: Vec<_> = info.partitions.iter().map(|p| p.role).collect();
    assert_eq!(
        roles,
        [Role::Esp, Role::Msr, Role::Data, Role::Data, Role::Recovery]
    );
    let fs: Vec<_> = info.partitions.iter().map(|p| p.fs.as_str()).collect();
    assert_eq!(fs, ["FAT32", "Unformatted", "NTFS", "exFAT", "NTFS"]);
    let data = &info.partitions[2];
    assert_eq!(data.letter().as_deref(), Some("D:"));
    assert_eq!(data.used_bytes, Some(5 * MIB));
    assert_eq!(data.label, "Data");
    assert_eq!(info.partitions[0].label, "FDESP");
    assert!(!info.flags.system && !info.flags.dynamic && !info.flags.bitlocker_locked);
    assert!(info.notes.is_empty(), "{:?}", info.notes);
    // Free space: 2 MiB between exFAT (ends at 81 MiB) and recovery (starts
    // at 83 MiB), and 2 MiB after recovery (ends at 93 MiB) up to the last
    // whole MiB before the GPT backup (95 MiB).
    assert_eq!(info.free_bytes(), 4 * MIB);
}

#[test]
fn detect_flags_from_fixtures() {
    // Windows running from the NTFS volume makes this the system disk.
    let mut os1 = os();
    os1.volumes = vec![OsVolume {
        offset: 100352 * 512,
        fs: "NTFS".into(),
        windows: true,
        ..Default::default()
    }];
    let info = describe(&mut disk(), &os1);
    assert!(info.flags.system);
    assert_eq!(info.partitions[2].role, Role::Windows);
    assert!(info.notes[0].contains("Windows is running from this disk"));

    // A BitLocker volume Windows can't read is locked.
    let mut d = disk();
    let mut s = [0u8; 512];
    s[..11].copy_from_slice(b"\xEB\x58\x90-FVE-FS-");
    s[510] = 0x55;
    s[511] = 0xAA;
    d.poke(141312 * 512, &s);
    let info = describe(&mut d, &os());
    assert_eq!(info.partitions[3].bitlocker, BitLocker::Locked);
    assert!(info.flags.bitlocker_locked);
    assert!(info.notes.iter().any(|n| n.contains("BitLocker and locked")));
    // ...and unlocked once Windows reports a file system for it.
    let mut os2 = os();
    os2.volumes = vec![OsVolume {
        offset: 141312 * 512,
        fs: "NTFS".into(),
        mounts: vec!["E:\\".into()],
        ..Default::default()
    }];
    let info = describe(&mut d, &os2);
    assert_eq!(info.partitions[3].bitlocker, BitLocker::Unlocked);
    assert_eq!(info.partitions[3].fs, "NTFS (BitLocker)");
    assert!(!info.flags.bitlocker_locked);

    // Hibernated volume.
    let mut os3 = os();
    os3.volumes = vec![OsVolume {
        offset: 100352 * 512,
        fs: "NTFS".into(),
        hibernated: true,
        ..Default::default()
    }];
    let info = describe(&mut disk(), &os3);
    assert!(info.flags.hibernated);
    assert!(info.notes.iter().any(|n| n.contains("hibernated")));

    // Bus-based flags pass through with notes.
    let mut os4 = os();
    os4.flags.storage_spaces = true;
    os4.flags.usb_bridge = true;
    let info = describe(&mut disk(), &os4);
    assert!(info.notes.iter().any(|n| n.contains("Storage Spaces")));
    assert!(info.notes.iter().any(|n| n.contains("USB")));
}

#[test]
fn dynamic_and_storage_spaces_from_partition_types() {
    use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
    use ferrodisk_core::identity::DiskIdentity;
    use ferrodisk_pt::gpt::{Gpt, GptEntry};
    use ferrodisk_pt::guid::{Guid, types};
    use ferrodisk_pt::mbr::{Mbr, MbrEntry, TYPE_LDM};

    let write_gpt = |ty: Guid| {
        let mut d = MemDisk::new(64 * MIB, 512);
        let mut g = Gpt::new(64 * MIB, 512).unwrap();
        g.add(GptEntry {
            type_guid: ty,
            unique_guid: Guid::random(),
            first_lba: 2048,
            last_lba: 4095,
            attributes: 0,
            name: String::new(),
        })
        .unwrap();
        let id = DiskIdentity::memory(&mut d).unwrap();
        let t = Guard::new(Mode::Normal)
            .authorize(&id, &g.extents(), "t")
            .unwrap();
        let mut w = SafeWriter::open(d, t, &id).unwrap();
        g.write(&mut w).unwrap();
        w.finish().unwrap()
    };
    let info = describe(&mut write_gpt(types::LDM_METADATA), &os());
    assert!(info.flags.dynamic);
    assert_eq!(info.partitions[0].role, Role::Managed);
    let info = describe(&mut write_gpt(types::STORAGE_SPACES), &os());
    assert!(info.flags.storage_spaces);

    let mut d = MemDisk::new(64 * MIB, 512);
    let mut m = Mbr::new(64 * MIB, 512);
    m.primaries[0] = MbrEntry {
        bootable: false,
        type_id: TYPE_LDM,
        start_lba: 2048,
        sectors: 2048,
    };
    let id = DiskIdentity::memory(&mut d).unwrap();
    let t = Guard::new(Mode::Normal)
        .authorize(&id, &m.extents(), "t")
        .unwrap();
    let mut w = SafeWriter::open(d, t, &id).unwrap();
    m.write(&mut w).unwrap();
    let mut d = w.finish().unwrap();
    let info = describe(&mut d, &os());
    assert_eq!(info.style, TableStyle::Mbr);
    assert!(info.flags.dynamic);
    assert!(info.notes.iter().any(|n| n.contains("dynamic disk")));
}

#[test]
fn damaged_and_empty_disks() {
    let mut d = MemDisk::new(8 * MIB, 512);
    let info = describe(&mut d, &os());
    assert_eq!(info.style, TableStyle::None);
    assert!(info.partitions.is_empty());
    assert_eq!(info.free_bytes(), 7 * MIB);
    // Break both GPT copies of the fixture.
    let mut d = disk();
    d.poke(512 + 20, &[0xFF]);
    let last = 96 * MIB - 512;
    d.poke(last + 20, &[0xFF]);
    let info = describe(&mut d, &os());
    assert_eq!(info.style, TableStyle::Damaged);
    assert!(info.flags.read_only);
    assert!(info.notes.iter().any(|n| n.contains("damaged")));
}
