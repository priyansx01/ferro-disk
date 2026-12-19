//! Surface test: read every sector and map the ones that fail (L15).
//!
//! Reads go in large chunks; a chunk that fails is split in half until the
//! unreadable sectors are found. The scan reports progress as it goes and
//! stops at its time limit with the map so far, marked partial, rather
//! than sitting at "99%".

use ferrodisk_core::io::BlockDevice;
use ferrodisk_core::progress::Progress;
use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SurfaceReport {
    /// Unreadable byte ranges (sector-aligned, merged).
    pub bad: Vec<(u64, u64)>,
    /// Bytes checked, from the start.
    pub checked: u64,
    pub total: u64,
    /// The time limit was reached before the end.
    pub partial: bool,
}

fn push(v: &mut Vec<(u64, u64)>, s: u64, n: u64) {
    if let Some(l) = v.last_mut()
        && l.0 + l.1 == s
    {
        l.1 += n;
        return;
    }
    v.push((s, n));
}

fn probe<D: BlockDevice + ?Sized>(
    dev: &mut D,
    s: u64,
    n: u64,
    ss: u64,
    buf: &mut [u8],
    bad: &mut Vec<(u64, u64)>,
) {
    if dev.read_at(s, &mut buf[..n as usize]).is_ok() {
        return;
    }
    if n <= ss {
        push(bad, s, n);
        return;
    }
    let half = (n / 2).div_ceil(ss) * ss;
    probe(dev, s, half, ss, buf, bad);
    probe(dev, s + half, n - half, ss, buf, bad);
}

/// Scans `[0, dev.len())` for at most `budget`.
pub fn scan<D: BlockDevice + ?Sized>(
    dev: &mut D,
    chunk: u64,
    budget: Duration,
    progress: &Mutex<Progress>,
) -> SurfaceReport {
    let ss = dev.logical_sector_size() as u64;
    let total = dev.len();
    let chunk = (chunk / ss).max(1) * ss;
    let mut buf = vec![0u8; chunk as usize];
    let mut bad = Vec::new();
    let started = Instant::now();
    if let Ok(mut p) = progress.lock() {
        p.start_phase(0, total);
    }
    let mut pos = 0;
    while pos < total {
        if started.elapsed() > budget {
            return SurfaceReport {
                bad,
                checked: pos,
                total,
                partial: true,
            };
        }
        let n = (total - pos).min(chunk);
        probe(dev, pos, n, ss, &mut buf, &mut bad);
        pos += n;
        if let Ok(mut p) = progress.lock() {
            p.set_done(pos);
        }
    }
    SurfaceReport {
        bad,
        checked: total,
        total,
        partial: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrodisk_core::io::{IoError, MemDisk};
    use ferrodisk_core::progress::Phase;

    /// A disk whose sectors in `bad` can't be read.
    struct Flaky(MemDisk, Vec<u64>);
    impl BlockDevice for Flaky {
        fn len(&self) -> u64 {
            self.0.len()
        }
        fn logical_sector_size(&self) -> u32 {
            512
        }
        fn read_at(&mut self, o: u64, b: &mut [u8]) -> Result<(), IoError> {
            let end = o + b.len() as u64;
            if self.1.iter().any(|&s| s * 512 >= o && s * 512 < end) {
                return Err(IoError::Injected("unreadable sector".into()));
            }
            self.0.read_at(o, b)
        }
    }

    fn progress() -> Mutex<Progress> {
        Mutex::new(Progress::new(vec![Phase {
            name: "Reading every sector".into(),
            weight: 1.0,
        }]))
    }

    #[test]
    fn finds_exact_bad_sectors() {
        let mut d = Flaky(MemDisk::new(8 << 20, 512), vec![100, 101, 102, 5000, 16383]);
        let r = scan(&mut d, 1 << 20, Duration::from_secs(60), &progress());
        assert!(!r.partial);
        assert_eq!(
            r.bad,
            vec![(100 * 512, 3 * 512), (5000 * 512, 512), (16383 * 512, 512)]
        );
    }

    #[test]
    fn stops_at_the_time_limit_with_what_it_has() {
        let mut d = Flaky(MemDisk::new(8 << 20, 512), vec![]);
        let r = scan(&mut d, 512, Duration::ZERO, &progress());
        assert!(r.partial);
        assert!(r.checked < r.total);
    }
}
