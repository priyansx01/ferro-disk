//! FAILURE-MODES P0-12: a power cut while the GPT is being rewritten must
//! always leave a readable table, equal to either the old or the new one.

use ferrodisk_core::fault::FaultyDisk;
use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
use ferrodisk_core::identity::DiskIdentity;
use ferrodisk_core::io::MemDisk;
use ferrodisk_pt::gpt::{self, Gpt, GptEntry};
use ferrodisk_pt::guid::{Guid, types};

const MIB: u64 = 1 << 20;

fn table(parts: &[(u64, u64)], sector: u32) -> Gpt {
    let mut g = Gpt::new(64 * MIB, sector).unwrap();
    let spm = MIB / sector as u64;
    for &(s, e) in parts {
        g.add(GptEntry {
            type_guid: types::BASIC_DATA,
            unique_guid: Guid::random(),
            first_lba: s * spm,
            last_lba: e * spm - 1,
            attributes: 0,
            name: format!("p{s}"),
        })
        .unwrap();
    }
    g
}

fn write(d: MemDisk, g: &Gpt) -> Result<MemDisk, MemDisk> {
    let mut d = d;
    let id = DiskIdentity::memory(&mut d).unwrap();
    let t = Guard::new(Mode::Normal)
        .authorize(&id, &g.extents(), "t")
        .unwrap();
    let mut w = SafeWriter::open(d, t, &id).unwrap();
    let r = g.write(&mut w);
    let d = w.device().clone();
    match r {
        Ok(()) => Ok(d),
        Err(_) => Err(d),
    }
}

#[test]
fn gpt_torn_write_leaves_a_valid_copy() {
    for sector in [512u32, 4096] {
        let old = table(&[(1, 10), (10, 20)], sector);
        let mut new = table(&[(1, 30), (30, 40), (40, 50)], sector);
        new.disk_guid = old.disk_guid;
        let base = write(MemDisk::new(64 * MIB, sector), &old).unwrap();
        for cut in 0..=5u64 {
            for tear in [false, true] {
                let mut d = base.clone();
                let id = DiskIdentity::memory(&mut d).unwrap();
                let t = Guard::new(Mode::Normal)
                    .authorize(&id, &new.extents(), "t")
                    .unwrap();
                let faulty = FaultyDisk::new(d, cut, tear);
                let mut w = SafeWriter::open(faulty, t, &id).unwrap();
                let _ = new.write(&mut w);
                let mut after = w.device().clone().into_inner();
                let r = gpt::read(&mut after).unwrap_or_else(|e| {
                    panic!("no readable GPT after cut at write {cut} (tear {tear}, {sector}): {e}")
                });
                let used: Vec<_> = r.gpt.used().map(|(_, e)| (e.first_lba, e.last_lba)).collect();
                let want_old: Vec<_> = old.used().map(|(_, e)| (e.first_lba, e.last_lba)).collect();
                let want_new: Vec<_> = new.used().map(|(_, e)| (e.first_lba, e.last_lba)).collect();
                assert!(
                    used == want_old || used == want_new,
                    "cut {cut}, tear {tear}: got a mix {used:?}"
                );
            }
        }
    }
}
