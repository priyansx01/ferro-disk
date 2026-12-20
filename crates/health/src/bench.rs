//! Read speed: sequential (large reads) and random 4 KiB reads. Reads
//! only, so it is safe on any disk.

use ferrodisk_core::io::BlockDevice;
use serde::Serialize;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Bench {
    pub sequential_mb_s: f64,
    pub random_4k_iops: f64,
}

/// Reads `seq_bytes` sequentially from the start, then `random` 4 KiB
/// reads at spread-out aligned offsets.
pub fn read_bench<D: BlockDevice + ?Sized>(
    dev: &mut D,
    seq_bytes: u64,
    random: u32,
) -> Result<Bench, ferrodisk_core::io::IoError> {
    let len = dev.len();
    let ss = dev.logical_sector_size() as u64;
    let chunk = 4u64 << 20;
    let mut buf = vec![0u8; chunk as usize];
    let seq = seq_bytes.min(len) / ss * ss;
    let t = Instant::now();
    let mut pos = 0;
    while pos < seq {
        let n = (seq - pos).min(chunk);
        dev.read_at(pos, &mut buf[..n as usize])?;
        pos += n;
    }
    let secs = t.elapsed().as_secs_f64().max(1e-9);
    let unit = 4096u64.max(ss);
    let slots = (len / unit).max(1);
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let t = Instant::now();
    for _ in 0..random {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        dev.read_at((x % slots) * unit, &mut buf[..unit as usize])?;
    }
    let rsecs = t.elapsed().as_secs_f64().max(1e-9);
    Ok(Bench {
        sequential_mb_s: seq as f64 / 1e6 / secs,
        random_4k_iops: random as f64 / rsecs,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn bench_reads_and_reports_positive_speeds() {
        let mut d = ferrodisk_core::io::MemDisk::new(16 << 20, 512);
        let b = super::read_bench(&mut d, 8 << 20, 200).unwrap();
        assert!(b.sequential_mb_s > 0.0 && b.random_4k_iops > 0.0);
    }
}
