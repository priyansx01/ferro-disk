//! Reads tables written by another tool (util-linux sfdisk), so the parser
//! is checked against real on-disk bytes, not only against itself.

use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::identity::DiskIdentity;
use ferrodisk_core::io::MemDisk;
use ferrodisk_pt::gpt::{self, attr};
use ferrodisk_pt::guid::types;
use ferrodisk_pt::mbr::{self, Mbr};
use ferrodisk_pt::{Guid, PartitionKind, PartitionTable, read_table};

const MIB: u64 = 1 << 20;

fn gpt512() -> MemDisk {
    MemDisk::from_fixture(include_bytes!("fixtures/gpt512.fdfx")).unwrap()
}
fn mbr_disk() -> MemDisk {
    MemDisk::from_fixture(include_bytes!("fixtures/mbr.fdfx")).unwrap()
}

#[test]
fn reads_sfdisk_gpt() {
    let mut d = gpt512();
    let PartitionTable::Gpt(r) = read_table(&mut d).unwrap() else {
        panic!("expected GPT")
    };
    assert!(r.is_clean(), "{r:?}");
    assert_eq!(
        r.gpt.disk_guid,
        "6f1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d".parse::<Guid>().unwrap()
    );
    // sfdisk reserves the first MiB: first usable LBA is 2048, not 34.
    assert_eq!(r.gpt.first_usable, 2048);
    let parts = PartitionTable::Gpt(r.clone()).partitions();
    let types: Vec<_> = parts.iter().map(|p| p.type_name()).collect();
    assert_eq!(
        types,
        [
            "EFI system",
            "Microsoft reserved",
            "Basic data",
            "Windows recovery"
        ]
    );
    assert_eq!(parts[0].start, MIB);
    assert_eq!(parts[0].len, 16 * MIB);
    assert_eq!(parts[2].start, 67584 * 512);
    let PartitionKind::Gpt {
        name,
        attributes,
        unique_guid,
        ..
    } = &parts[3].kind
    else {
        panic!()
    };
    assert_eq!(name, "Recovery");
    assert_eq!(*attributes, attr::REQUIRED | attr::MS_NO_DRIVE_LETTER);
    assert_eq!(unique_guid.to_string(), "41111111-2222-4333-8444-555555555555");
    // sfdisk aligns the end down to a MiB boundary.
    assert_eq!(parts[3].end(), 129024 * 512);
    assert!(parts[3].end() <= (r.gpt.last_usable + 1) * 512);
}

#[test]
fn rewritten_sfdisk_gpt_is_byte_identical() {
    // Ferrodisk writing back what it read must give exactly sfdisk's bytes
    // for the headers and entry arrays.
    let mut orig = gpt512();
    let PartitionTable::Gpt(r) = read_table(&mut orig).unwrap() else {
        panic!()
    };
    let mut d = MemDisk::new(ferrodisk_core::io::BlockDevice::len(&orig), 512);
    let id = DiskIdentity::memory(&mut d).unwrap();
    let t = Guard::new(Mode::Normal)
        .authorize(&id, &r.gpt.extents(), "t")
        .unwrap();
    let mut w = SafeWriter::open(d, t, &id).unwrap();
    r.gpt.write(&mut w).unwrap();
    let d = w.finish().unwrap();
    let last = ferrodisk_core::io::BlockDevice::len(&orig) - 512;
    for (off, len) in [
        (512u64, 512u64),
        (1024, 16384),
        (last - 16384, 16384),
        (last, 512),
    ] {
        let (o, l) = (off as usize, len as usize);
        assert_eq!(&d.bytes()[o..o + l], &orig.bytes()[o..o + l], "differs at {off}");
    }
}

#[test]
fn reads_sfdisk_mbr_with_logicals() {
    let mut d = mbr_disk();
    let PartitionTable::Mbr(m) = read_table(&mut d).unwrap() else {
        panic!("expected MBR")
    };
    assert_eq!(m.disk_signature, 0x1234abcd);
    assert_eq!(m.logicals.len(), 3);
    let parts = PartitionTable::Mbr(m.clone()).partitions();
    let nums: Vec<_> = parts.iter().map(|p| p.number).collect();
    assert_eq!(nums, [1, 2, 5, 6, 7]);
    assert!(matches!(
        parts[0].kind,
        PartitionKind::Mbr {
            bootable: true,
            type_id: 7,
            logical: false
        }
    ));
    assert!(matches!(
        parts[4].kind,
        PartitionKind::Mbr {
            type_id: 0x83,
            logical: true,
            ..
        }
    ));
    assert_eq!(parts[2].start, 110592 * 512);
    assert_eq!(parts[4].end(), 128 * MIB);
}

#[test]
fn rewritten_sfdisk_mbr_reads_back_the_same() {
    let mut orig = mbr_disk();
    let m = Mbr::read(&mut orig).unwrap();
    let mut d = MemDisk::new(ferrodisk_core::io::BlockDevice::len(&orig), 512);
    let id = DiskIdentity::memory(&mut d).unwrap();
    let t = Guard::new(Mode::Normal)
        .authorize(&id, &m.extents(), "t")
        .unwrap();
    let mut w = SafeWriter::open(d, t, &id).unwrap();
    m.write(&mut w).unwrap();
    let mut d = w.finish().unwrap();
    assert_eq!(Mbr::read(&mut d).unwrap(), m);
    // Partition entries of sector 0 match sfdisk's (CHS bytes aside).
    for i in 0..4 {
        let o = 446 + 16 * i;
        assert_eq!(d.bytes()[o], orig.bytes()[o], "status of entry {i}");
        assert_eq!(&d.bytes()[o + 4..o + 5], &orig.bytes()[o + 4..o + 5]);
        assert_eq!(&d.bytes()[o + 8..o + 16], &orig.bytes()[o + 8..o + 16]);
    }
}

#[test]
fn corrupt_primary_falls_back_to_backup_on_real_table() {
    let mut d = gpt512();
    d.poke(512 + 90, &[0xAA]);
    let r = gpt::read(&mut d).unwrap();
    assert!(r.primary.is_some());
    assert_eq!(r.gpt.used().count(), 4);
    assert!(r.gpt.used().any(|(_, e)| e.type_guid == types::WINDOWS_RECOVERY));
    let _ = mbr::TYPE_NTFS;
}
