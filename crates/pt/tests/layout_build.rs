//! Building tables from layouts across several operations of one Apply.

use ferrodisk_core::plan::{FsType, Layout, Op, Style, simulate};
use ferrodisk_pt::PartitionTable;
use ferrodisk_pt::gpt::GptReport;
use ferrodisk_pt::layout::{Table, build};

const MIB: u64 = 1 << 20;

fn blank(style: Style) -> Layout {
    Layout {
        disk_number: 1,
        size: 512 * MIB,
        sector: 512,
        style,
        parts: vec![],
        next_id: 1,
        letters_elsewhere: vec![],
        protected: None,
    }
}

fn create(start: u64, len: u64, logical: bool) -> Op {
    Op::Create {
        start: start * MIB,
        len: len * MIB,
        fs: FsType::Ntfs,
        label: String::new(),
        letter: None,
        logical,
    }
}

fn as_read(t: Table) -> PartitionTable {
    match t {
        Table::Gpt(gpt) => PartitionTable::Gpt(GptReport {
            gpt,
            primary: None,
            backup: None,
            warnings: vec![],
        }),
        Table::Mbr(m) => PartitionTable::Mbr(m),
        Table::None => PartitionTable::None,
    }
}

/// A partition created by an earlier step of the same Apply keeps its GUID
/// when a later step writes the table again (Windows would otherwise see a
/// different partition and drop its mount points).
#[test]
fn new_gpt_partition_keeps_its_guid_across_steps() {
    let l1 = simulate(&blank(Style::Gpt), &create(1, 64, false)).unwrap();
    let t1 = as_read(build(&l1, &PartitionTable::None).unwrap());
    let PartitionTable::Gpt(r1) = &t1 else { panic!() };
    let guid = r1.gpt.entries[0].unique_guid;
    let l2 = simulate(&l1, &create(65, 64, false)).unwrap();
    let Table::Gpt(g2) = build(&l2, &t1).unwrap() else {
        panic!()
    };
    assert_eq!(g2.entries[0].unique_guid, guid);
    assert_ne!(g2.entries[1].unique_guid, guid);
}

/// Primaries created in the same Apply as the first logical take slot 1
/// before the extended entry, so Windows numbers them 1, 5, 6.
#[test]
fn new_mbr_primary_comes_before_new_extended() {
    let mut l = blank(Style::Mbr);
    let mut t = PartitionTable::None;
    for op in [
        create(1, 100, false),
        create(102, 100, true),
        create(203, 100, true),
    ] {
        l = simulate(&l, &op).unwrap();
        t = as_read(build(&l, &t).unwrap());
    }
    let PartitionTable::Mbr(m) = &t else { panic!() };
    assert_eq!(m.primaries[0].start_lba, MIB / 512);
    assert!(ferrodisk_pt::mbr::is_extended(m.primaries[1].type_id));
    assert_eq!(m.logicals.len(), 2);
}
