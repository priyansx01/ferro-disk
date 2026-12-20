//! Operations built from the basic ones: align, resize with move, extend
//! into space that isn't next to the partition, take space from one
//! partition for another, and split.
//!
//! Each returns the list of basic operations to queue. Every one of them is
//! still simulated and checked when it is pushed onto the pending queue, so
//! these helpers can't produce a plan the planner would refuse.

use crate::plan::{ALIGN, FsType, Layout, Op, PartId, PlanError, simulate};
use crate::units::{align_down, align_up};

/// Simulates `ops` in order, returning the final layout.
pub fn simulate_all(l: &Layout, ops: &[Op]) -> Result<Layout, PlanError> {
    ops.iter().try_fold(l.clone(), |cur, op| simulate(&cur, op))
}

/// Moves a partition that doesn't start on a 1 MiB boundary onto one,
/// towards the start of the disk if there is room, else towards the end.
pub fn align(l: &Layout, id: PartId) -> Result<Vec<Op>, PlanError> {
    let p = l.part(id)?;
    let down = align_down(p.start, ALIGN);
    let up = align_up(p.start, ALIGN);
    if down == p.start {
        return Err(PlanError::NoChange);
    }
    let first = [Op::Move { id, new_start: down }];
    match simulate_all(l, &first) {
        Ok(_) => Ok(first.to_vec()),
        Err(_) => {
            let second = vec![Op::Move { id, new_start: up }];
            simulate_all(l, &second)?;
            Ok(second)
        }
    }
}

/// Moves and resizes a partition so it covers `[new_start, new_start +
/// new_len)`. Shrinks before moving, so less data moves, and grows after.
pub fn resize_move(l: &Layout, id: PartId, new_start: u64, new_len: u64) -> Result<Vec<Op>, PlanError> {
    let p = l.part(id)?;
    let mv = (new_start != p.start).then_some(Op::Move { id, new_start });
    let rs = (new_len != p.len).then_some(Op::Resize { id, new_len });
    let ops: Vec<Op> = if new_len < p.len {
        rs.into_iter().chain(mv).collect()
    } else {
        mv.into_iter().chain(rs).collect()
    };
    if ops.is_empty() {
        return Err(PlanError::NoChange);
    }
    simulate_all(l, &ops)?;
    Ok(ops)
}

/// Grows partition `id` into the free gap that starts at `gap_start`, even
/// when other partitions sit between them: those are moved along to make
/// the gap adjacent, then `id` is extended (and moved, if the gap is before
/// it).
pub fn extend_into(l: &Layout, id: PartId, gap_start: u64, gap_len: u64) -> Result<Vec<Op>, PlanError> {
    let p = l.part(id)?.clone();
    let gap_len = align_down(gap_len, ALIGN);
    if gap_len == 0 {
        return Err(PlanError::Empty);
    }
    let mut ops = Vec::new();
    if gap_start >= p.end() {
        // Partitions between us and the gap shift right by the gap's size,
        // the one nearest the gap first.
        let mut between: Vec<_> = l
            .parts
            .iter()
            .filter(|q| q.start >= p.end() && q.end() <= gap_start)
            .collect();
        between.sort_by_key(|q| std::cmp::Reverse(q.start));
        for q in between {
            ops.push(Op::Move {
                id: q.id,
                new_start: q.start + gap_len,
            });
        }
        ops.push(Op::Resize {
            id,
            new_len: p.len + gap_len,
        });
    } else if gap_start + gap_len <= p.start {
        // Partitions between the gap and us shift left, nearest the gap
        // first; then we move left and grow back to our old end.
        let mut between: Vec<_> = l
            .parts
            .iter()
            .filter(|q| q.start >= gap_start + gap_len && q.end() <= p.start)
            .collect();
        between.sort_by_key(|q| q.start);
        for q in between {
            ops.push(Op::Move {
                id: q.id,
                new_start: q.start - gap_len,
            });
        }
        ops.push(Op::Move {
            id,
            new_start: p.start - gap_len,
        });
        ops.push(Op::Resize {
            id,
            new_len: p.len + gap_len,
        });
    } else {
        return Err(PlanError::Overlap {
            with: "the gap".into(),
        });
    }
    simulate_all(l, &ops)?;
    Ok(ops)
}

/// Takes `bytes` from the end of partition `from` and gives them to `to`.
pub fn allocate(l: &Layout, from: PartId, to: PartId, bytes: u64) -> Result<Vec<Op>, PlanError> {
    let bytes = align_down(bytes, ALIGN);
    let f = l.part(from)?;
    if bytes == 0 || bytes >= f.len {
        return Err(PlanError::Empty);
    }
    let mut ops = vec![Op::Resize {
        id: from,
        new_len: f.len - bytes,
    }];
    let shrunk = simulate_all(l, &ops)?;
    ops.extend(extend_into(&shrunk, to, f.end() - bytes, bytes)?);
    simulate_all(l, &ops)?;
    Ok(ops)
}

/// Splits partition `id`: it shrinks to `first_len`, and a new empty
/// partition fills the space after it. Files are not moved into the new
/// partition.
pub fn split(l: &Layout, id: PartId, first_len: u64, fs: FsType, label: &str) -> Result<Vec<Op>, PlanError> {
    let p = l.part(id)?.clone();
    let first_len = align_down(first_len, ALIGN);
    // A new logical partition needs the MiB before it for its EBR.
    let gap = if p.logical { ALIGN } else { 0 };
    if first_len == 0 || first_len + gap + ALIGN > p.len {
        return Err(PlanError::Empty);
    }
    let new_start = p.start + first_len + gap;
    let ops = vec![
        Op::Resize {
            id,
            new_len: first_len,
        },
        Op::Create {
            start: new_start,
            len: align_down(p.end() - new_start, ALIGN),
            fs,
            label: label.to_string(),
            letter: None,
            logical: p.logical,
        },
    ];
    simulate_all(l, &ops)?;
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{PlanPart, Style};
    use crate::units::MIB;

    fn layout(style: Style, parts: &[(u64, u64)]) -> Layout {
        let mut l = Layout {
            disk_number: 1,
            size: 1024 * MIB,
            sector: 512,
            style,
            parts: vec![],
            next_id: 1,
            letters_elsewhere: vec![],
            protected: None,
        };
        for &(s, n) in parts {
            l = simulate(
                &l,
                &Op::Create {
                    start: s * MIB,
                    len: n * MIB,
                    fs: FsType::Ntfs,
                    label: String::new(),
                    letter: None,
                    logical: false,
                },
            )
            .unwrap();
        }
        // Pretend these existed on the disk, half full.
        for p in &mut l.parts {
            p.orig = Some((p.start, p.len));
            p.used = Some(p.len / 4);
        }
        l
    }

    fn part(l: &Layout, id: PartId) -> &PlanPart {
        l.part(id).unwrap()
    }

    #[test]
    fn extend_into_space_past_another_partition() {
        // 1: 1..101, 2: 101..201, free 201..401.
        let l = layout(Style::Gpt, &[(1, 100), (101, 100)]);
        let ops = extend_into(&l, 1, 201 * MIB, 200 * MIB).unwrap();
        let fin = simulate_all(&l, &ops).unwrap();
        assert_eq!(part(&fin, 1).len, 300 * MIB);
        assert_eq!(part(&fin, 2).start, 301 * MIB);
    }

    #[test]
    fn extend_into_space_before() {
        // free 1..101, 1: 101..201, 2: 201..301.
        let l = layout(Style::Gpt, &[(101, 100), (201, 100)]);
        let ops = extend_into(&l, 2, MIB, 100 * MIB).unwrap();
        let fin = simulate_all(&l, &ops).unwrap();
        assert_eq!((part(&fin, 1).start, part(&fin, 1).len), (MIB, 100 * MIB));
        assert_eq!((part(&fin, 2).start, part(&fin, 2).len), (101 * MIB, 200 * MIB));
    }

    #[test]
    fn allocate_moves_space_between_partitions() {
        let l = layout(Style::Gpt, &[(1, 100), (101, 400)]);
        // 2 gives 100 MiB to 1.
        let ops = allocate(&l, 2, 1, 100 * MIB).unwrap();
        let fin = simulate_all(&l, &ops).unwrap();
        assert_eq!(part(&fin, 1).len, 200 * MIB);
        assert_eq!((part(&fin, 2).start, part(&fin, 2).len), (201 * MIB, 300 * MIB));
    }

    #[test]
    fn split_leaves_a_new_partition() {
        let l = layout(Style::Gpt, &[(1, 400)]);
        let ops = split(&l, 1, 200 * MIB, FsType::Ntfs, "B").unwrap();
        let fin = simulate_all(&l, &ops).unwrap();
        assert_eq!(fin.parts.len(), 2);
        assert_eq!(part(&fin, 2).start, 201 * MIB);
        assert_eq!(part(&fin, 2).len, 200 * MIB);
        // Below the used space plus headroom.
        assert!(matches!(
            split(&l, 1, 150 * MIB, FsType::Ntfs, "B"),
            Err(PlanError::TooSmall { .. })
        ));
        // Too small to split.
        assert!(split(&l, 1, 10 * MIB, FsType::Ntfs, "B").is_err());
    }

    #[test]
    fn resize_move_orders_shrink_first() {
        let l = layout(Style::Gpt, &[(101, 400)]);
        let ops = resize_move(&l, 1, MIB, 200 * MIB).unwrap();
        assert!(matches!(ops[0], Op::Resize { .. }));
        assert!(matches!(ops[1], Op::Move { .. }));
        let ops = resize_move(&l, 1, MIB, 500 * MIB).unwrap();
        assert!(matches!(ops[0], Op::Move { .. }));
    }

    #[test]
    fn align_an_old_unaligned_partition() {
        let mut l = layout(Style::Mbr, &[]);
        let mut p = layout(Style::Mbr, &[(1, 100)]).parts[0].clone();
        // Old tools started partitions at sector 63.
        p.start = 63 * 512;
        p.len = 100 * MIB - 63 * 512;
        p.orig = Some((p.start, p.len));
        l.parts.push(p);
        l.next_id = 2;
        let ops = align(&l, 1).unwrap();
        let fin = simulate_all(&l, &ops).unwrap();
        assert_eq!(part(&fin, 1).start, MIB);
        assert_eq!(part(&fin, 1).len, 100 * MIB - 63 * 512, "size kept");
    }

    #[test]
    fn convert_round_trip_keeps_partitions() {
        let l = layout(Style::Mbr, &[(1, 100), (101, 100)]);
        let g = simulate(&l, &Op::ConvertStyle { to: Style::Gpt }).unwrap();
        assert_eq!(g.parts.len(), 2);
        assert_eq!(g.style, Style::Gpt);
        let m = simulate(&g, &Op::ConvertStyle { to: Style::Mbr }).unwrap();
        let geo = |l: &Layout| l.parts.iter().map(|p| (p.start, p.len)).collect::<Vec<_>>();
        assert_eq!(geo(&m), geo(&l));
    }

    #[test]
    fn convert_to_mbr_refuses_five_partitions() {
        let l = layout(Style::Gpt, &[(1, 10), (11, 10), (21, 10), (31, 10), (41, 10)]);
        assert!(matches!(
            simulate(&l, &Op::ConvertStyle { to: Style::Mbr }),
            Err(PlanError::CannotConvert(_))
        ));
    }

    #[test]
    fn primary_to_logical_and_back() {
        let l = layout(Style::Mbr, &[(1, 100), (102, 100)]);
        let lg = simulate(&l, &Op::SetLogical { id: 2, logical: true }).unwrap();
        assert!(part(&lg, 2).logical);
        // Partition 1 starts at the first MiB, which has no room for an EBR.
        assert!(simulate(&l, &Op::SetLogical { id: 1, logical: true }).is_err());
        let back = simulate(
            &lg,
            &Op::SetLogical {
                id: 2,
                logical: false,
            },
        )
        .unwrap();
        assert!(!part(&back, 2).logical);
    }
}
