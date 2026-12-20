//! Planner and simulator: rules, limits with reasons, and a property test
//! that random disks plus random operation sequences always give a valid
//! layout (no overlaps, aligned, within the disk, within table limits).

use ferrodisk_core::plan::{
    ALIGN, FsType, Layout, Limit, Op, PartType, PlanError, PlanPart, Style, WipeMethod, largest_free,
    simulate, validate,
};
use ferrodisk_core::units::{GIB, MIB, TIB};
use proptest::prelude::*;

fn disk(size: u64, style: Style) -> Layout {
    Layout {
        disk_number: 1,
        size,
        sector: 512,
        style,
        parts: vec![],
        next_id: 1,
        letters_elsewhere: vec!['C', 'D'],
        protected: None,
    }
}

fn create(start: u64, len: u64, fs: FsType) -> Op {
    Op::Create {
        start,
        len,
        fs,
        label: String::new(),
        letter: None,
        logical: false,
    }
}

fn run(l: &Layout, ops: &[Op]) -> Result<Layout, PlanError> {
    let mut cur = l.clone();
    for op in ops {
        cur = simulate(&cur, op)?;
    }
    Ok(cur)
}

#[test]
fn create_and_delete() {
    let l = run(
        &disk(64 * GIB, Style::Gpt),
        &[create(MIB, 10 * GIB, FsType::Ntfs)],
    )
    .unwrap();
    assert_eq!(l.parts.len(), 1);
    assert_eq!(l.parts[0].ptype, PartType::Gpt(PartType::GPT_BASIC_DATA.into()));
    let l = simulate(&l, &Op::Delete { id: 1 }).unwrap();
    assert!(l.parts.is_empty());
}

#[test]
fn planner_rejects_unaligned_overlap_and_out_of_range() {
    let base = run(
        &disk(64 * GIB, Style::Gpt),
        &[create(MIB, 10 * GIB, FsType::Ntfs)],
    )
    .unwrap();
    assert!(matches!(
        simulate(&base, &create(11 * GIB + 512, GIB, FsType::Ntfs)),
        Err(PlanError::NotAligned { .. })
    ));
    assert!(matches!(
        simulate(&base, &create(5 * GIB, GIB, FsType::Ntfs)),
        Err(PlanError::Overlap { .. })
    ));
    assert!(matches!(
        simulate(&base, &create(0, GIB, FsType::Ntfs)),
        Err(PlanError::OutOfRange { .. })
    ));
    assert!(matches!(
        simulate(&base, &create(63 * GIB, GIB, FsType::Ntfs)),
        Err(PlanError::OutOfRange { .. })
    ));
    assert!(matches!(
        simulate(&disk(GIB, Style::None), &create(MIB, MIB, FsType::Ntfs)),
        Err(PlanError::NotInitialised)
    ));
}

#[test]
fn mbr_limits() {
    let mut l = disk(64 * GIB, Style::Mbr);
    for i in 0..4 {
        l = simulate(&l, &create(MIB + i * GIB, GIB - MIB, FsType::Ntfs)).unwrap();
    }
    assert_eq!(
        simulate(&l, &create(10 * GIB, GIB, FsType::Ntfs)),
        Err(PlanError::MbrPrimaryLimit)
    );
    // Logical partitions: 3 primaries + logicals.
    let mut l = disk(64 * GIB, Style::Mbr);
    for i in 0..3 {
        l = simulate(&l, &create(MIB + i * GIB, GIB - MIB, FsType::Ntfs)).unwrap();
    }
    for i in 0..5 {
        let op = Op::Create {
            start: 10 * GIB + i * GIB,
            len: GIB - MIB,
            fs: FsType::Ntfs,
            label: String::new(),
            letter: None,
            logical: true,
        };
        l = simulate(&l, &op).unwrap();
    }
    assert_eq!(l.parts.iter().filter(|p| p.logical).count(), 5);
    assert_eq!(
        simulate(&l, &create(30 * GIB, GIB, FsType::Ntfs)),
        Err(PlanError::MbrPrimaryLimit)
    );
    // A primary can't be placed between logicals.
    let mut l2 = l.clone();
    l2 = simulate(&l2, &Op::Delete { id: 1 }).unwrap();
    assert!(simulate(&l2, &create(12 * GIB, MIB, FsType::Ntfs)).is_err());
    // 2 TiB limit on a 3 TiB MBR disk.
    let big = disk(3 * TIB, Style::Mbr);
    assert_eq!(
        simulate(&big, &create(MIB, 2 * TIB + GIB, FsType::Ntfs)),
        Err(PlanError::Mbr2TiB)
    );
    assert!(simulate(&big, &create(MIB, 2 * TIB - MIB, FsType::Ntfs)).is_ok());
    // GPT logicals don't exist.
    let op = Op::Create {
        start: MIB,
        len: MIB,
        fs: FsType::Ntfs,
        label: String::new(),
        letter: None,
        logical: true,
    };
    assert_eq!(simulate(&disk(GIB, Style::Gpt), &op), Err(PlanError::BadLogical));
}

#[test]
fn resize_limit_has_reason() {
    // L2: C: followed directly by the recovery partition can't grow, and
    // the error says which partition is in the way and what to do.
    let mut l = disk(256 * GIB, Style::Gpt);
    l = simulate(&l, &create(MIB, 100 * GIB, FsType::Ntfs)).unwrap();
    l = simulate(&l, &create(100 * GIB + MIB, GIB, FsType::Ntfs)).unwrap();
    l.parts[1].ptype = PartType::Gpt(PartType::GPT_RECOVERY.into());
    l.parts[1].label = "Recovery".into();
    l.parts[0].letter = Some('E');
    let err = simulate(
        &l,
        &Op::Resize {
            id: 1,
            new_len: 200 * GIB,
        },
    )
    .unwrap_err();
    let text = err.to_string();
    assert!(text.contains("Windows recovery"), "{text}");
    assert!(text.contains("Move or delete"), "{text}");
    match err {
        PlanError::TooBig {
            limit: Limit::NextPartition { .. },
            ..
        } => {}
        e => panic!("{e:?}"),
    }
    // The last partition can grow to the end of the disk, and no further.
    let (_, max, limit) = l.resize_limits(2).unwrap();
    assert_eq!(limit, Limit::EndOfDisk);
    assert!(simulate(&l, &Op::Resize { id: 2, new_len: max }).is_ok());
    assert!(
        simulate(
            &l,
            &Op::Resize {
                id: 2,
                new_len: max + MIB
            }
        )
        .is_err()
    );
}

#[test]
fn shrink_respects_used_space() {
    let mut l = run(
        &disk(64 * GIB, Style::Gpt),
        &[create(MIB, 20 * GIB, FsType::Ntfs)],
    )
    .unwrap();
    l.parts[0].used = Some(10 * GIB);
    let err = simulate(
        &l,
        &Op::Resize {
            id: 1,
            new_len: 10 * GIB,
        },
    )
    .unwrap_err();
    assert!(matches!(err, PlanError::TooSmall { .. }), "{err:?}");
    assert!(err.to_string().contains("in use"));
    assert!(
        simulate(
            &l,
            &Op::Resize {
                id: 1,
                new_len: 12 * GIB
            }
        )
        .is_ok()
    );
    l.parts[0].used = None;
    assert!(matches!(
        simulate(
            &l,
            &Op::Resize {
                id: 1,
                new_len: 12 * GIB
            }
        ),
        Err(PlanError::TooSmall { .. })
    ));
    // Only NTFS resizes in place.
    let l = run(
        &disk(64 * GIB, Style::Gpt),
        &[create(MIB, 2 * GIB, FsType::Fat32)],
    )
    .unwrap();
    assert!(matches!(
        simulate(
            &l,
            &Op::Resize {
                id: 1,
                new_len: 3 * GIB
            }
        ),
        Err(PlanError::CannotResize { .. })
    ));
}

#[test]
fn protected_partitions_refuse_changes() {
    let mut l = run(&disk(64 * GIB, Style::Gpt), &[create(MIB, 2 * GIB, FsType::Ntfs)]).unwrap();
    l.parts[0].protected = Some("Volume E: is encrypted with BitLocker and locked.".into());
    for op in [
        Op::Delete { id: 1 },
        Op::Format {
            id: 1,
            fs: FsType::Ntfs,
            label: String::new(),
        },
        Op::SetLetter {
            id: 1,
            letter: Some('F'),
        },
        Op::Wipe {
            id: None,
            method: WipeMethod::Zero,
        },
    ] {
        let e = simulate(&l, &op).unwrap_err();
        assert!(e.to_string().contains("BitLocker"), "{op:?}: {e}");
    }
    let mut whole = l.clone();
    whole.parts[0].protected = None;
    whole.protected = Some("This is a dynamic disk.".into());
    assert!(simulate(&whole, &Op::Delete { id: 1 }).is_err());
}

#[test]
fn unmounted_ntfs_hibernation_unknown_is_refused() {
    let mut l = run(
        &disk(64 * GIB, Style::Gpt),
        &[create(MIB, 20 * GIB, FsType::Ntfs)],
    )
    .unwrap();
    l.parts[0].used = Some(GIB);
    l.parts[0].fs_locked = Some("can't check hibernation".into());
    assert!(matches!(
        simulate(
            &l,
            &Op::Resize {
                id: 1,
                new_len: 10 * GIB
            }
        ),
        Err(PlanError::Protected(_))
    ));
    assert!(matches!(
        simulate(
            &l,
            &Op::SetLabel {
                id: 1,
                label: "x".into()
            }
        ),
        Err(PlanError::Protected(_))
    ));
    // Deleting or formatting destroys the file system anyway, so is allowed.
    assert!(
        simulate(
            &l,
            &Op::Format {
                id: 1,
                fs: FsType::Ntfs,
                label: String::new()
            }
        )
        .is_ok()
    );
    assert!(simulate(&l, &Op::Delete { id: 1 }).is_ok());
}

#[test]
fn letters_labels_types_active() {
    let l = run(
        &disk(64 * GIB, Style::Mbr),
        &[
            create(MIB, GIB, FsType::Fat32),
            create(GIB + MIB, GIB, FsType::Ntfs),
        ],
    )
    .unwrap();
    assert_eq!(
        simulate(
            &l,
            &Op::SetLetter {
                id: 1,
                letter: Some('D')
            }
        ),
        Err(PlanError::LetterInUse('D'))
    );
    assert_eq!(
        simulate(
            &l,
            &Op::SetLetter {
                id: 1,
                letter: Some('C')
            }
        ),
        Err(PlanError::BadLetter('C'))
    );
    assert_eq!(
        simulate(
            &l,
            &Op::SetLetter {
                id: 1,
                letter: Some('A')
            }
        ),
        Err(PlanError::BadLetter('A'))
    );
    let l2 = simulate(
        &l,
        &Op::SetLetter {
            id: 1,
            letter: Some('F'),
        },
    )
    .unwrap();
    assert_eq!(
        simulate(
            &l2,
            &Op::SetLetter {
                id: 2,
                letter: Some('F')
            }
        ),
        Err(PlanError::LetterInUse('F'))
    );
    assert!(matches!(
        simulate(
            &l,
            &Op::SetLabel {
                id: 1,
                label: "TWELVE CHARS".into()
            }
        ),
        Err(PlanError::LabelTooLong { max: 11, .. })
    ));
    let l3 = simulate(&l, &Op::SetActive { id: 2 }).unwrap();
    let l3 = simulate(&l3, &Op::SetActive { id: 1 }).unwrap();
    assert_eq!(l3.parts.iter().filter(|p| p.active).count(), 1);
    assert!(l3.parts[0].active);
    assert_eq!(
        simulate(&disk(GIB, Style::Gpt), &Op::SetActive { id: 1 }),
        Err(PlanError::NoSuchPartition)
    );
    assert!(matches!(
        simulate(
            &l,
            &Op::SetType {
                id: 1,
                ptype: PartType::Gpt(PartType::GPT_ESP.into())
            }
        ),
        Err(PlanError::WrongStyle { .. })
    ));
    let l4 = simulate(
        &l,
        &Op::SetType {
            id: 1,
            ptype: PartType::Mbr(0x27),
        },
    )
    .unwrap();
    assert_eq!(l4.parts[0].ptype, PartType::Mbr(0x27));
    let l5 = simulate(
        &l,
        &Op::Format {
            id: 1,
            fs: FsType::Ntfs,
            label: "Data".into(),
        },
    )
    .unwrap();
    assert_eq!(
        l5.parts[0].ptype,
        PartType::Mbr(0x07),
        "MBR type follows the new file system"
    );
}

#[test]
fn initialise_and_wipe_disk() {
    let l = simulate(&disk(GIB, Style::None), &Op::Initialize { style: Style::Gpt }).unwrap();
    assert_eq!(l.style, Style::Gpt);
    let l = simulate(&l, &create(MIB, 100 * MIB, FsType::ExFat)).unwrap();
    assert_eq!(
        simulate(&l, &Op::Initialize { style: Style::Mbr }),
        Err(PlanError::DiskNotEmpty)
    );
    let w = simulate(
        &l,
        &Op::Wipe {
            id: None,
            method: WipeMethod::Zero,
        },
    )
    .unwrap();
    assert_eq!(w.style, Style::None);
    assert!(w.parts.is_empty());
}

#[test]
fn existing_unaligned_partitions_are_kept() {
    // An old XP-style partition at sector 63 is accepted as long as the
    // plan doesn't move or resize it.
    let mut l = disk(64 * GIB, Style::Mbr);
    l.parts.push(PlanPart {
        id: 1,
        start: 63 * 512,
        len: 10 * GIB - 63 * 512,
        ptype: PartType::Mbr(0x07),
        uid: String::new(),
        name: String::new(),
        fs: FsType::Ntfs,
        label: String::new(),
        letter: Some('E'),
        hidden: false,
        active: true,
        logical: false,
        used: Some(GIB),
        protected: None,
        fs_locked: None,
        orig: Some((63 * 512, 10 * GIB - 63 * 512)),
    });
    l.next_id = 2;
    assert!(validate(&l).is_ok());
    let l2 = simulate(&l, &create(10 * GIB, GIB, FsType::Ntfs)).unwrap();
    assert!(
        simulate(
            &l2,
            &Op::SetLabel {
                id: 1,
                label: "Old".into()
            }
        )
        .is_ok()
    );
}

#[test]
fn largest_free_gap() {
    let l = run(
        &disk(64 * GIB, Style::Gpt),
        &[
            create(MIB, GIB, FsType::Ntfs),
            create(10 * GIB, GIB, FsType::Ntfs),
        ],
    )
    .unwrap();
    let (s, len) = largest_free(&l).unwrap();
    assert_eq!(s, 11 * GIB);
    assert_eq!(len, l.usable().1 - 11 * GIB);
}

// ---- property test ----

fn arb_style() -> impl Strategy<Value = Style> {
    prop_oneof![Just(Style::Gpt), Just(Style::Mbr)]
}

fn arb_op(size: u64) -> impl Strategy<Value = Op> {
    let mib = size / MIB;
    let id = 1u32..12;
    prop_oneof![
        4 => (0..mib, 1..(mib / 3).max(2), any::<bool>(), 0u8..3).prop_map(|(s, l, logical, f)| Op::Create {
            start: s * MIB,
            len: l * MIB,
            fs: [FsType::Ntfs, FsType::Fat32, FsType::ExFat][f as usize],
            label: String::new(),
            letter: None,
            logical,
        }),
        // Sometimes deliberately unaligned.
        1 => (0..size, 1..size).prop_map(|(s, l)| create(s, l, FsType::Ntfs)),
        2 => id.clone().prop_map(|id| Op::Delete { id }),
        2 => (id.clone(), 1..(mib / 2).max(2)).prop_map(|(id, l)| Op::Resize { id, new_len: l * MIB }),
        1 => (id.clone(), 0u8..3).prop_map(|(id, f)| Op::Format {
            id,
            fs: [FsType::Ntfs, FsType::Fat32, FsType::ExFat][f as usize],
            label: "L".into()
        }),
        1 => (id.clone(), prop::option::of(b'D'..=b'Z')).prop_map(|(id, c)| Op::SetLetter { id, letter: c.map(|c| c as char) }),
        1 => id.clone().prop_map(|id| Op::SetActive { id }),
        1 => (id.clone(), any::<bool>()).prop_map(|(id, hidden)| Op::SetHidden { id, hidden }),
        1 => id.clone().prop_map(|id| Op::Wipe { id: Some(id), method: WipeMethod::Zero }),
        3 => (id.clone(), 0..mib).prop_map(|(id, s)| Op::Move { id, new_start: s * MIB }),
        1 => (id.clone(), 0..size).prop_map(|(id, s)| Op::Move { id, new_start: s }),
        1 => (id, any::<bool>()).prop_map(|(id, logical)| Op::SetLogical { id, logical }),
        1 => prop_oneof![Just(Style::Gpt), Just(Style::Mbr)].prop_map(|to| Op::ConvertStyle { to }),
    ]
}

fn check_invariants(l: &Layout) {
    validate(l).unwrap();
    let (first, last) = l.usable();
    let mut v: Vec<_> = l.parts.iter().collect();
    v.sort_by_key(|p| p.start);
    for p in &v {
        assert_eq!(p.start % ALIGN, 0);
        assert_eq!(p.len % ALIGN, 0);
        assert!(p.start >= first && p.end() <= last && p.end() <= l.size);
        assert!(p.len >= ALIGN);
    }
    for w in v.windows(2) {
        assert!(w[1].start >= w[0].end(), "overlap {:?}", (w[0], w[1]));
    }
    match l.style {
        Style::Gpt => assert!(l.parts.len() <= 128),
        Style::Mbr => {
            let prim = l.parts.iter().filter(|p| !p.logical).count();
            let ext = usize::from(l.parts.iter().any(|p| p.logical));
            assert!(prim + ext <= 4);
            assert!(l.parts.iter().all(|p| p.end() <= 2 * TIB));
        }
        Style::None => assert!(l.parts.is_empty()),
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 10_000, ..ProptestConfig::default() })]
    #[test]
    fn planner_always_aligns_1mib(
        size_gib in 1u64..4096,
        style in arb_style(),
        ops in prop::collection::vec(arb_op(64 * GIB), 1..25),
    ) {
        let size = size_gib * GIB;
        let mut cur = disk(size, style);
        for op in &ops {
            if let Ok(next) = simulate(&cur, op) {
                check_invariants(&next);
                cur = next;
            }
        }
    }
}
