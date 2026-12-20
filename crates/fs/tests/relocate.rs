//! Updating the recorded start in real boot sectors (made by mkfs.vfat,
//! mkntfs and mkfs.exfat) after a move.

use ferrodisk_core::guard::{Extent, Guard, Mode, SafeWriter};
use ferrodisk_core::identity::DiskIdentity;
use ferrodisk_core::io::MemDisk;
use ferrodisk_fs::boot::{FsKind, probe};
use ferrodisk_fs::relocate::{Patched, exfat_checksum, patch_start};

const SS: u64 = 512;
const DST: u64 = 120 << 20;

fn fixture() -> MemDisk {
    MemDisk::from_fixture(include_bytes!("fixtures/gpt-mixed.fdfx")).unwrap()
}

/// Copies the partition at `start` (sectors) to `DST` on a bigger disk and
/// patches it there.
fn moved(start: u64, len: u64) -> (MemDisk, Patched) {
    let src = fixture();
    let mut big = vec![0u8; (200 << 20) as usize];
    let (s, n) = ((start * SS) as usize, (len * SS) as usize);
    big[DST as usize..DST as usize + n].copy_from_slice(&src.bytes()[s..s + n]);
    let mut d = MemDisk::from_bytes(big, SS as u32);
    let id = DiskIdentity::memory(&mut d).unwrap();
    let tok = Guard::new(Mode::Normal)
        .authorize(&id, &[Extent::new(DST, len * SS)], "relocate")
        .unwrap();
    let mut w = SafeWriter::open(d, tok, &id).unwrap();
    let p = patch_start(&mut w, DST, len * SS).unwrap();
    (w.finish().unwrap(), p)
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

#[test]
fn ntfs_primary_and_backup_are_updated() {
    let (d, p) = moved(100352, 40960);
    assert_eq!(p, Patched::Ntfs { backup: true });
    let b = d.bytes();
    let at = DST as usize;
    assert_eq!(u32_at(b, at + 28) as u64, DST / SS);
    let backup = at + (40960 - 1) * SS as usize;
    assert_eq!(&b[backup + 3..backup + 11], b"NTFS    ");
    assert_eq!(u32_at(b, backup + 28) as u64, DST / SS);
    assert_eq!(probe(&b[at..at + 512]).kind, FsKind::Ntfs);
}

#[test]
fn fat32_primary_and_backup_are_updated() {
    let (d, p) = moved(2048, 65536);
    assert_eq!(p, Patched::Fat { backup: true });
    let b = d.bytes();
    let at = DST as usize;
    assert_eq!(u32_at(b, at + 28) as u64, DST / SS);
    assert_eq!(u32_at(b, at + 6 * 512 + 28) as u64, DST / SS);
    assert_eq!(probe(&b[at..at + 512]).kind, FsKind::Fat32);
}

#[test]
fn exfat_checksum_matches_mkfs_and_is_redone() {
    // The algorithm agrees with what mkfs.exfat wrote.
    let f = fixture();
    let at = (141312 * SS) as usize;
    let region = &f.bytes()[at..at + 12 * 512];
    assert_eq!(exfat_checksum(&region[..11 * 512]), u32_at(region, 11 * 512));

    let (d, p) = moved(141312, 24576);
    assert_eq!(p, Patched::ExFat);
    let b = d.bytes();
    let at = DST as usize;
    let main = &b[at..at + 12 * 512];
    assert_eq!(u64::from_le_bytes(main[64..72].try_into().unwrap()), DST / SS);
    let sum = exfat_checksum(&main[..11 * 512]);
    assert!(
        main[11 * 512..]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|c| u32::from_le_bytes(*c) == sum)
    );
    assert_eq!(&b[at + 12 * 512..at + 24 * 512], main, "backup region matches");
    assert_eq!(probe(&main[..512]).kind, FsKind::ExFat);
}

#[test]
fn unknown_data_is_left_alone() {
    let (d, p) = moved(67584, 32768); // Microsoft reserved: no file system
    assert!(matches!(p, Patched::Nothing(_)));
    let f = fixture();
    let s = (67584 * SS) as usize;
    assert_eq!(
        &d.bytes()[DST as usize..DST as usize + 4096],
        &f.bytes()[s..s + 4096]
    );
}
