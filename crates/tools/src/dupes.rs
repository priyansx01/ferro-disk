//! Files with identical content: grouped by size, then by the BLAKE3 hash
//! of their first 64 KiB, then of the whole file, so most files are never
//! read in full. Empty files are ignored.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

fn hash(path: &Path, limit: Option<u64>) -> Option<[u8; 32]> {
    let f = std::fs::File::open(path).ok()?;
    let mut h = blake3::Hasher::new();
    let mut r: Box<dyn Read> = match limit {
        Some(n) => Box::new(f.take(n)),
        None => Box::new(f),
    };
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = r.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(*h.finalize().as_bytes())
}

/// Groups of two or more identical files, largest first.
pub fn duplicates(files: &[(PathBuf, u64)]) -> Vec<(u64, Vec<PathBuf>)> {
    let mut by_size: HashMap<u64, Vec<&PathBuf>> = HashMap::new();
    for (p, n) in files.iter().filter(|f| f.1 > 0) {
        by_size.entry(*n).or_default().push(p);
    }
    let mut out = Vec::new();
    for (size, group) in by_size.into_iter().filter(|g| g.1.len() > 1) {
        let mut by_head: HashMap<[u8; 32], Vec<&PathBuf>> = HashMap::new();
        for p in group {
            if let Some(h) = hash(p, Some(64 * 1024)) {
                by_head.entry(h).or_default().push(p);
            }
        }
        for g in by_head.into_values().filter(|g| g.len() > 1) {
            let mut by_full: HashMap<[u8; 32], Vec<PathBuf>> = HashMap::new();
            for p in g {
                let h = if size <= 64 * 1024 {
                    hash(p, Some(64 * 1024))
                } else {
                    hash(p, None)
                };
                if let Some(h) = h {
                    by_full.entry(h).or_default().push(p.clone());
                }
            }
            for mut g in by_full.into_values().filter(|g| g.len() > 1) {
                g.sort();
                out.push((size, g));
            }
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_content_grouped_same_size_different_content_not() {
        let d = tempfile::tempdir().unwrap();
        let mk = |name: &str, data: &[u8]| {
            let p = d.path().join(name);
            std::fs::write(&p, data).unwrap();
            (p, data.len() as u64)
        };
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let mut big2 = big.clone();
        *big2.last_mut().unwrap() ^= 1; // same size and first 64 KiB
        let files = vec![
            mk("a", b"hello"),
            mk("b", b"hello"),
            mk("c", b"world"),
            mk("big1", &big),
            mk("big2", &big),
            mk("big3", &big2),
            mk("empty1", b""),
            mk("empty2", b""),
        ];
        let g = duplicates(&files);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].0, 200_000);
        assert_eq!(g[0].1, vec![d.path().join("big1"), d.path().join("big2")]);
        assert_eq!(g[1].1, vec![d.path().join("a"), d.path().join("b")]);
    }
}
