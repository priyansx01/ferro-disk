//! The target disk's layout for a whole-disk clone.
//!
//! Every partition keeps its offset and size, so boot loaders and the
//! recovery partition's position relative to Windows stay as they were.
//! On a larger target, one data partition can grow into the extra space
//! (after the copy, by the file system's own extend). A target too small
//! for the source layout is refused before anything starts, with what to
//! shrink first (L10).

use ferrodisk_core::plan::{ALIGN, FsType, Layout, PartId, PartType, PlanError, Style, validate};
use ferrodisk_core::units::{Bytes, align_down};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CloneError {
    #[error(
        "The target disk uses {target}-byte sectors and the source {from}-byte ones. File systems \
         don't survive a copy between the two, so Ferrodisk won't clone across them."
    )]
    SectorSize { from: u32, target: u32 },
    #[error(
        "The target disk is too small: the source's partitions end at {need}, and the target holds \
         {have}. Shrink {what} by at least {by} first, then clone."
    )]
    TooSmall {
        need: Bytes,
        have: Bytes,
        what: String,
        by: Bytes,
    },
    #[error("The source and target are the same disk.")]
    SameDisk,
    #[error("The source disk has no partition table to clone.")]
    NoTable,
    #[error("The target disk isn't empty: {0}. Ferrodisk only clones onto a disk with nothing to lose.")]
    TargetNotEmpty(String),
    #[error(transparent)]
    Plan(#[from] PlanError),
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ClonePlan {
    pub target: Layout,
    /// (partition id, bytes to copy) for each partition; ids are the same
    /// in the source and the target.
    pub parts: Vec<(PartId, u64)>,
    /// The partition that grows into a larger target, if any.
    pub grown: Option<PartId>,
}

/// Picks the partition to grow on a larger target: the last NTFS data
/// partition, if nothing but recovery-type partitions follow it.
fn growable(src: &Layout) -> Option<PartId> {
    let mut v: Vec<_> = src.parts.iter().collect();
    v.sort_by_key(|p| p.start);
    let last_data = v
        .iter()
        .rposition(|p| p.fs == FsType::Ntfs && p.ptype == PartType::data(src.style, p.fs))?;
    // A recovery partition right after Windows would stay where it is and
    // block the growth; growing then means moving it first (L2).
    (last_data == v.len() - 1).then(|| v[last_data].id)
}

/// Plans a clone of `src` onto an empty target of `size` bytes with
/// `sector`-byte sectors.
pub fn plan(
    src: &Layout,
    size: u64,
    sector: u32,
    target_parts: usize,
    grow: bool,
) -> Result<ClonePlan, CloneError> {
    if src.style == Style::None {
        return Err(CloneError::NoTable);
    }
    if sector != src.sector {
        return Err(CloneError::SectorSize {
            from: src.sector,
            target: sector,
        });
    }
    if target_parts > 0 {
        return Err(CloneError::TargetNotEmpty(format!(
            "it has {target_parts} partitions"
        )));
    }
    let mut target = Layout {
        disk_number: u32::MAX,
        size,
        sector,
        style: src.style,
        parts: Vec::new(),
        next_id: src.next_id,
        letters_elsewhere: Vec::new(),
        protected: None,
    };
    let (_, usable_end) = target.usable();
    let need = src.parts.iter().map(|p| p.end()).max().unwrap_or(ALIGN);
    if need > usable_end {
        let last = src
            .parts
            .iter()
            .max_by_key(|p| p.end())
            .expect("a partition ends at need");
        return Err(CloneError::TooSmall {
            need: Bytes(need),
            have: Bytes(usable_end),
            what: match last.letter {
                Some(c) => format!("{c}:"),
                None => format!("the last partition ({})", last.id),
            },
            by: Bytes(need - usable_end),
        });
    }
    for p in &src.parts {
        let mut q = p.clone();
        // New IDs, so Windows doesn't see two disks with the same GUIDs or
        // signature (L12); letters are Windows' to give the new volumes.
        q.uid = String::new();
        q.letter = None;
        q.protected = None;
        q.fs_locked = None;
        q.orig = Some((p.start, p.len));
        target.parts.push(q);
    }
    let mut grown = None;
    if let Some(id) = if grow { growable(src) } else { None } {
        let p = src.part(id)?;
        let new_len = align_down(usable_end - p.start, ALIGN);
        if new_len > p.len
            && let Some(q) = target.parts.iter_mut().find(|q| q.id == id)
        {
            q.len = new_len;
            grown = Some(id);
        }
    }
    validate(&target)?;
    Ok(ClonePlan {
        target,
        parts: src.parts.iter().map(|p| (p.id, p.len)).collect(),
        grown,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrodisk_core::plan::{Op, simulate};
    use ferrodisk_core::units::{GIB, MIB};

    fn windows_like(size: u64, recovery_last: bool) -> Layout {
        let mut l = Layout {
            disk_number: 0,
            size,
            sector: 512,
            style: Style::Gpt,
            parts: vec![],
            next_id: 1,
            letters_elsewhere: vec![],
            protected: None,
        };
        let mk = |l: &Layout, s, n| {
            simulate(
                l,
                &Op::Create {
                    start: s,
                    len: n,
                    fs: FsType::Ntfs,
                    label: String::new(),
                    letter: None,
                    logical: false,
                },
            )
            .unwrap()
        };
        l = mk(&l, MIB, 100 * MIB);
        l = mk(&l, 101 * MIB, 20 * GIB);
        if recovery_last {
            l = mk(&l, 101 * MIB + 20 * GIB, 600 * MIB);
            l.parts[2].ptype = PartType::Gpt(PartType::GPT_RECOVERY.into());
        }
        l.parts[1].letter = Some('C');
        l.parts[1].uid = "0a000001-0000-4000-8000-000000000001".into();
        l
    }

    #[test]
    fn same_places_new_ids() {
        let src = windows_like(32 * GIB, true);
        let p = plan(&src, 64 * GIB, 512, 0, true).unwrap();
        for (a, b) in src.parts.iter().zip(&p.target.parts) {
            assert_eq!((a.start, a.len), (b.start, b.len));
            assert!(b.uid.is_empty(), "new GUIDs");
            assert!(b.letter.is_none());
        }
        // Recovery sits after Windows, so nothing grows (it would have to move).
        assert_eq!(p.grown, None);
    }

    #[test]
    fn last_data_partition_grows() {
        let src = windows_like(32 * GIB, false);
        let p = plan(&src, 64 * GIB, 512, 0, true).unwrap();
        assert_eq!(p.grown, Some(src.parts[1].id));
        assert!(p.target.part(src.parts[1].id).unwrap().len > 60 * GIB);
        validate(&p.target).unwrap();
    }

    #[test]
    fn too_small_and_sector_mismatch_are_refused_up_front() {
        let src = windows_like(32 * GIB, true);
        let e = plan(&src, 16 * GIB, 512, 0, true).unwrap_err();
        assert!(matches!(e, CloneError::TooSmall { .. }), "{e}");
        assert!(e.to_string().contains("Shrink"));
        assert!(matches!(
            plan(&src, 64 * GIB, 4096, 0, true),
            Err(CloneError::SectorSize { .. })
        ));
        assert!(matches!(
            plan(&src, 64 * GIB, 512, 2, true),
            Err(CloneError::TargetNotEmpty(_))
        ));
    }
}
