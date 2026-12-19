//! Which byte ranges of a volume hold data, so a clone copies only those.
//!
//! The rule for every file system: copy every cluster the file system
//! marks in use, plus everything outside its cluster area (boot sectors,
//! reserved sectors, FATs, and the NTFS backup boot sector after the last
//! cluster). When the file system isn't one Ferrodisk can read, or its
//! metadata doesn't make sense, the whole volume is copied.

use crate::reader::RangeReader;
use ferrodisk_core::io::BlockDevice;
use ferrodisk_fs::boot::{FsKind, probe};
use std::io::Read;

/// Byte ranges (volume-relative, sorted, not overlapping) to copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsedMap {
    pub ranges: Vec<(u64, u64)>,
    /// How the map was made, for the log and the report.
    pub source: Source,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    NtfsBitmap {
        clusters: u64,
        used: u64,
        cluster_size: u64,
    },
    Fat32 {
        clusters: u64,
        used: u64,
        cluster_size: u64,
    },
    /// Copied whole, and why.
    Whole(String),
}

impl UsedMap {
    pub fn whole(len: u64, why: impl Into<String>) -> UsedMap {
        UsedMap {
            ranges: vec![(0, len)],
            source: Source::Whole(why.into()),
        }
    }

    pub fn bytes(&self) -> u64 {
        self.ranges.iter().map(|r| r.1).sum()
    }
}

/// Adds `[s, s + n)` to sorted, merged ranges built in increasing order.
fn push(v: &mut Vec<(u64, u64)>, s: u64, n: u64) {
    if n == 0 {
        return;
    }
    if let Some(last) = v.last_mut()
        && last.0 + last.1 >= s
    {
        let end = (last.0 + last.1).max(s + n);
        last.1 = end - last.0;
        return;
    }
    v.push((s, n));
}

/// Turns a cluster bitmap into byte ranges, with `heap` the byte offset of
/// cluster 0 (NTFS) or of cluster 2 (FAT), and everything before the heap
/// and after the last cluster added.
fn from_bitmap(bits: &[u8], clusters: u64, cluster: u64, heap: u64, len: u64) -> Vec<(u64, u64)> {
    let mut v = Vec::new();
    push(&mut v, 0, heap.min(len));
    let mut run_start: Option<u64> = None;
    for c in 0..clusters {
        let used = bits
            .get((c / 8) as usize)
            .is_some_and(|b| b & (1 << (c % 8)) != 0);
        match (used, run_start) {
            (true, None) => run_start = Some(c),
            (false, Some(s)) => {
                push(&mut v, heap + s * cluster, (c - s) * cluster);
                run_start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = run_start {
        push(&mut v, heap + s * cluster, (clusters - s) * cluster);
    }
    let tail = (heap + clusters * cluster).min(len);
    push(&mut v, tail, len - tail);
    v.retain(|r| r.1 > 0);
    v
}

fn count_bits(bits: &[u8], clusters: u64) -> u64 {
    (0..clusters)
        .filter(|c| {
            bits.get((c / 8) as usize)
                .is_some_and(|b| b & (1 << (c % 8)) != 0)
        })
        .count() as u64
}

/// Reads the used map of the volume at `[base, base + len)` of `dev`.
pub fn used_map<D: BlockDevice + ?Sized>(dev: &mut D, base: u64, len: u64) -> UsedMap {
    let ss = dev.logical_sector_size() as u64;
    let mut first = vec![0u8; 4096.max(ss as usize)];
    if dev.read_at(base, &mut first).is_err() {
        return UsedMap::whole(len, "its first sectors couldn't be read");
    }
    let info = probe(&first);
    let r = match info.kind {
        FsKind::Ntfs => ntfs_map(dev, base, len),
        FsKind::Fat32 => fat32_map(dev, base, len, &first),
        other => Err(format!(
            "Ferrodisk can't read which parts of {} hold data yet",
            other.name()
        )),
    };
    r.unwrap_or_else(|why| UsedMap::whole(len, why))
}

fn ntfs_map<D: BlockDevice + ?Sized>(dev: &mut D, base: u64, len: u64) -> Result<UsedMap, String> {
    let mut rd = RangeReader::new(dev, base, len);
    let fs = ntfs::Ntfs::new(&mut rd).map_err(|e| format!("NTFS boot sector: {e}"))?;
    let cluster = fs.cluster_size() as u64;
    let clusters = fs.size() / cluster;
    let file = fs
        .file(&mut rd, ntfs::KnownNtfsFileRecordNumber::Bitmap as u64)
        .map_err(|e| format!("NTFS $Bitmap record: {e}"))?;
    let item = file
        .data(&mut rd, "")
        .ok_or("NTFS $Bitmap has no data")?
        .map_err(|e| format!("NTFS $Bitmap data: {e}"))?;
    let attr = item
        .to_attribute()
        .map_err(|e| format!("NTFS $Bitmap attribute: {e}"))?;
    let need = clusters.div_ceil(8);
    if attr.value_length() < need {
        return Err("NTFS $Bitmap is shorter than the volume".into());
    }
    let mut value = attr
        .value(&mut rd)
        .map_err(|e| format!("NTFS $Bitmap value: {e}"))?;
    let mut bits = vec![0u8; need as usize];
    {
        use ntfs::NtfsReadSeek;
        value
            .read_exact(&mut rd, &mut bits)
            .map_err(|e| format!("reading NTFS $Bitmap: {e}"))?;
    }
    let used = count_bits(&bits, clusters);
    Ok(UsedMap {
        ranges: from_bitmap(&bits, clusters, cluster, 0, len),
        source: Source::NtfsBitmap {
            clusters,
            used,
            cluster_size: cluster,
        },
    })
}

fn u16_at(b: &[u8], o: usize) -> u64 {
    u16::from_le_bytes([b[o], b[o + 1]]) as u64
}
fn u32_at(b: &[u8], o: usize) -> u64 {
    u32::from_le_bytes(b[o..o + 4].try_into().expect("4 bytes")) as u64
}

fn fat32_map<D: BlockDevice + ?Sized>(dev: &mut D, base: u64, len: u64, b: &[u8]) -> Result<UsedMap, String> {
    let bps = u16_at(b, 11);
    let spc = b[13] as u64;
    let reserved = u16_at(b, 14);
    let fats = b[16] as u64;
    let total = if u16_at(b, 19) != 0 {
        u16_at(b, 19)
    } else {
        u32_at(b, 32)
    };
    let fat_sectors = u32_at(b, 36);
    if bps == 0 || spc == 0 || fats == 0 || fat_sectors == 0 {
        return Err("FAT32 boot sector values make no sense".into());
    }
    let heap = (reserved + fats * fat_sectors) * bps;
    let cluster = spc * bps;
    let clusters = (total * bps).saturating_sub(heap) / cluster;
    if heap >= len || (clusters + 2) * 4 > fat_sectors * bps {
        return Err("FAT32 layout doesn't fit the partition".into());
    }
    let mut fat = vec![0u8; ((clusters + 2) * 4) as usize];
    RangeReader::new(dev, base + reserved * bps, fat_sectors * bps)
        .read_exact(&mut fat)
        .map_err(|e| format!("reading the FAT: {e}"))?;
    let mut bits = vec![0u8; clusters.div_ceil(8) as usize];
    for c in 0..clusters {
        let e = u32_at(&fat, ((c + 2) * 4) as usize) & 0x0FFF_FFFF;
        // Free is 0; a bad cluster (0x0FFFFFF7) holds nothing to copy.
        if e != 0 && e != 0x0FFF_FFF7 {
            bits[(c / 8) as usize] |= 1 << (c % 8);
        }
    }
    let used = count_bits(&bits, clusters);
    Ok(UsedMap {
        ranges: from_bitmap(&bits, clusters, cluster, heap, len),
        source: Source::Fat32 {
            clusters,
            used,
            cluster_size: cluster,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_to_ranges_merges_runs_and_keeps_edges() {
        // Clusters 0,1 and 4 used of 8 (1 KiB each), heap at 2 KiB, 12 KiB volume.
        let r = from_bitmap(&[0b0001_0011], 8, 1024, 2048, 12 * 1024);
        assert_eq!(r, vec![(0, 4096), (6144, 1024), (10240, 2048)]);
    }

    #[test]
    fn all_used_is_one_range() {
        let r = from_bitmap(&[0xFF], 8, 512, 0, 4096);
        assert_eq!(r, vec![(0, 4096)]);
    }
}
