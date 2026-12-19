//! Copies a disk's partitions onto an empty target and proves the copy.
//!
//! Only the ranges each file system marks in use are copied (see
//! [`crate::used`]). Each chunk's BLAKE3 hash is taken as it is read, and
//! after the copy every chunk is read back from the target and checked.
//! The source is only ever read, so an interrupted clone is simply started
//! again; nothing on the source needs undoing.

use crate::plan::ClonePlan;
use crate::used::{Source, UsedMap, used_map};
use ferrodisk_core::guard::{Extent, SafeWriter, WriteError};
use ferrodisk_core::io::{BlockDevice, BlockWrite, IoError};
use ferrodisk_core::plan::PartId;
use ferrodisk_core::progress::Progress;
use ferrodisk_pt::PartitionTable;
use ferrodisk_pt::layout::{self, LayoutError, Table};
use std::sync::Mutex;

const CHUNK: u64 = 4 << 20;

#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Io(#[from] IoError),
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error(transparent)]
    Gpt(#[from] ferrodisk_pt::gpt::GptError),
    #[error(transparent)]
    Mbr(#[from] ferrodisk_pt::mbr::MbrError),
    #[error(
        "Partition {part} on the target read back differently from the source at byte {offset}. \
         Don't use the target disk; it may be failing."
    )]
    VerifyFailed { part: PartId, offset: u64 },
    #[error("The clone was stopped.")]
    Stopped,
}

/// Where each partition's data is read from: the source disk itself, or
/// (for a live clone) a snapshot of the volume.
pub trait Sources {
    /// The device and byte offset where partition `id` (`len` bytes) starts.
    fn source(&mut self, id: PartId, disk_offset: u64, len: u64) -> (&mut dyn BlockDevice, u64);
    /// The source disk itself, for the few sectors past the end of a
    /// snapshot device (a shadow copy can be shorter than its partition).
    fn disk(&mut self) -> &mut dyn BlockDevice;
}

/// Reads every partition straight from the source disk.
#[derive(Debug)]
pub struct FromDisk<'a, D: BlockDevice>(pub &'a mut D);

impl<D: BlockDevice> Sources for FromDisk<'_, D> {
    fn source(&mut self, _id: PartId, disk_offset: u64, _len: u64) -> (&mut dyn BlockDevice, u64) {
        (self.0, disk_offset)
    }
    fn disk(&mut self) -> &mut dyn BlockDevice {
        self.0
    }
}

#[derive(Debug, Clone)]
pub struct PartReport {
    pub id: PartId,
    pub copied: u64,
    pub how: Source,
    /// Bytes a snapshot couldn't give, read from the disk instead.
    pub from_disk: u64,
}

/// Reads `b.len()` bytes at `off` in partition `id`. Whatever the source
/// device can't give (only a snapshot can end early or refuse its last
/// sectors) is read from the disk itself, sector by sector; returns how
/// many bytes came from the disk that way.
fn read_part<S: Sources>(
    sources: &mut S,
    id: PartId,
    disk_off: u64,
    len: u64,
    off: u64,
    b: &mut [u8],
) -> Result<u64, CopyError> {
    let (dev, base) = sources.source(id, disk_off, len);
    let k = b.len() as u64;
    let avail = dev.len().saturating_sub(base).saturating_sub(off).min(k);
    if avail == k && dev.read_at(base + off, b).is_ok() {
        return Ok(0);
    }
    if base == disk_off && avail == k {
        // Reading the disk itself failed: that is a real error.
        let (dev, base) = sources.source(id, disk_off, len);
        dev.read_at(base + off, b)?;
        return Ok(0);
    }
    let ss = dev.logical_sector_size() as u64;
    let mut from_disk = 0;
    let mut o = 0;
    while o < k {
        let n = ss.min(k - o);
        let (dev, base) = sources.source(id, disk_off, len);
        let piece = &mut b[o as usize..(o + n) as usize];
        if off + o + n > avail + off || dev.read_at(base + off + o, piece).is_err() {
            sources.disk().read_at(disk_off + off + o, piece).map_err(|e| {
                CopyError::Io(IoError::os(
                    format!("partition {id} at byte {}", off + o),
                    std::io::Error::other(e.to_string()),
                ))
            })?;
            from_disk += n;
        }
        o += n;
    }
    Ok(from_disk)
}

/// Byte ranges a clone writes on the target: its table areas and every
/// partition.
pub fn target_extents(plan: &ClonePlan) -> Vec<Extent> {
    let size = plan.target.size;
    let a = ferrodisk_core::plan::ALIGN;
    let mut v = vec![
        Extent::new(0, a.min(size)),
        Extent::new(size - a.min(size), a.min(size)),
    ];
    v.extend(plan.target.parts.iter().map(|p| Extent::new(p.start, p.len)));
    v
}

/// The table to write on the target: new disk and partition IDs; an MBR
/// keeps the source's boot code so a BIOS disk still starts.
pub fn target_table(plan: &ClonePlan, source_table: &PartitionTable) -> Result<Table, CopyError> {
    let mut t = layout::build(&plan.target, &PartitionTable::None)?;
    if let (Table::Mbr(m), PartitionTable::Mbr(src)) = (&mut t, source_table) {
        m.boot_code = src.boot_code.clone();
    }
    Ok(t)
}

/// Clones every partition in `plan`. The target table is written first,
/// then the data; the caller rescans and grows the grown partition's file
/// system afterwards.
pub fn clone_disk<S: Sources, D: BlockWrite>(
    sources: &mut S,
    source_table: &PartitionTable,
    plan: &ClonePlan,
    w: &mut SafeWriter<D>,
    progress: &Mutex<Progress>,
    stop: &mut dyn FnMut() -> bool,
) -> Result<Vec<PartReport>, CopyError> {
    let t = target_table(plan, source_table)?;
    // Clear the target's first sectors of each partition before the table
    // points at them, so a half-done clone never shows an old volume.
    for p in &plan.target.parts {
        w.write_at(p.start, &vec![0u8; CHUNK.min(p.len) as usize])?;
    }
    match &t {
        Table::Gpt(g) => g.write(w)?,
        Table::Mbr(m) => m.write(w)?,
        Table::None => {}
    }
    w.flush()?;
    // Work out every partition's used ranges first, so progress is real.
    let mut maps: Vec<(PartId, u64, UsedMap)> = Vec::new();
    for &(id, len) in &plan.parts {
        let src = plan
            .target
            .part(id)
            .map(|p| p.orig.map_or(p.start, |o| o.0))
            .unwrap_or(0);
        let (dev, base) = sources.source(id, src, len);
        maps.push((id, src, used_map(dev, base, len)));
    }
    let total: u64 = maps.iter().map(|m| m.2.bytes()).sum();
    if let Ok(mut p) = progress.lock() {
        p.start_phase(0, total * 2);
    }
    let mut buf = vec![0u8; CHUNK as usize];
    let mut reports = Vec::new();
    for (id, src_off, map) in &maps {
        let dst = plan.target.part(*id).map(|p| p.start).unwrap_or(*src_off);
        let len = plan.parts.iter().find(|e| e.0 == *id).map_or(0, |e| e.1);
        let mut hashes = Vec::new();
        let mut live_bytes = 0u64;
        for &(s, n) in &map.ranges {
            let mut o = 0;
            while o < n {
                if stop() {
                    return Err(CopyError::Stopped);
                }
                let k = (n - o).min(CHUNK);
                let b = &mut buf[..k as usize];
                live_bytes += read_part(sources, *id, *src_off, len, s + o, b)?;
                hashes.push((s + o, k, *blake3::hash(b).as_bytes()));
                w.write_at(dst + s + o, b)?;
                o += k;
                if let Ok(mut p) = progress.lock() {
                    p.advance(k);
                }
            }
        }
        w.flush()?;
        // Read the target back.
        for (off, k, h) in &hashes {
            let b = &mut buf[..*k as usize];
            w.read_at(dst + off, b)?;
            if blake3::hash(b).as_bytes() != h {
                return Err(CopyError::VerifyFailed {
                    part: *id,
                    offset: *off,
                });
            }
            if let Ok(mut p) = progress.lock() {
                p.advance(*k);
            }
        }
        if live_bytes > 0 {
            tracing::warn!(
                part = id,
                live_bytes,
                "some sectors came from the disk, not the snapshot"
            );
        }
        tracing::info!(part = id, bytes = map.bytes(), how = ?map.source, "partition cloned and verified");
        reports.push(PartReport {
            id: *id,
            copied: map.bytes(),
            how: map.source.clone(),
            from_disk: live_bytes,
        });
    }
    Ok(reports)
}
