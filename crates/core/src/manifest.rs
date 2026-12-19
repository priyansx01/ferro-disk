//! BLAKE3 hash manifests (FAILURE-MODES P0-4).
//!
//! A [`Manifest`] records every file under a folder with its size, its whole
//! hash and one hash per 1 MiB block, so a comparison says which file and
//! which block changed. A [`BlockManifest`] does the same for a raw byte
//! range of a disk.

use crate::io::{BlockDevice, IoError};
use crate::units::MIB;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Block size used for per-block hashes.
pub const BLOCK: u64 = MIB;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub size: u64,
    pub hash: String,
    pub blocks: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    /// Path relative to the root, with `/` separators.
    pub files: BTreeMap<String, FileEntry>,
}

/// One difference between two manifests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mismatch {
    Missing(String),
    Extra(String),
    Size {
        path: String,
        expected: u64,
        actual: u64,
    },
    Content {
        path: String,
        first_bad_block: u64,
    },
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Mismatch::Missing(p) => write!(f, "missing: {p}"),
            Mismatch::Extra(p) => write!(f, "unexpected file: {p}"),
            Mismatch::Size {
                path,
                expected,
                actual,
            } => write!(f, "size changed: {path} ({expected} -> {actual} bytes)"),
            Mismatch::Content {
                path,
                first_bad_block,
            } => write!(
                f,
                "content changed: {path} (first bad 1 MiB block {first_bad_block})"
            ),
        }
    }
}

impl Manifest {
    pub const VERSION: u32 = 1;

    /// Hashes every regular file under `root`.
    pub fn build(root: &Path) -> io::Result<Manifest> {
        let mut files = BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let ty = entry.file_type()?;
                let path = entry.path();
                if ty.is_dir() {
                    stack.push(path);
                } else if ty.is_file() {
                    let rel = relative(root, &path);
                    files.insert(rel, hash_file(&path)?);
                }
            }
        }
        Ok(Manifest {
            version: Self::VERSION,
            files,
        })
    }

    pub fn total_bytes(&self) -> u64 {
        self.files.values().map(|f| f.size).sum()
    }

    /// Every difference between `self` (expected) and `actual`.
    pub fn compare(&self, actual: &Manifest) -> Vec<Mismatch> {
        let mut out = Vec::new();
        for (path, want) in &self.files {
            match actual.files.get(path) {
                None => out.push(Mismatch::Missing(path.clone())),
                Some(got) if got.size != want.size => out.push(Mismatch::Size {
                    path: path.clone(),
                    expected: want.size,
                    actual: got.size,
                }),
                Some(got) if got.hash != want.hash => {
                    let first_bad_block = want
                        .blocks
                        .iter()
                        .zip(&got.blocks)
                        .position(|(a, b)| a != b)
                        .unwrap_or(0) as u64;
                    out.push(Mismatch::Content {
                        path: path.clone(),
                        first_bad_block,
                    });
                }
                Some(_) => {}
            }
        }
        for path in actual.files.keys() {
            if !self.files.contains_key(path) {
                out.push(Mismatch::Extra(path.clone()));
            }
        }
        out
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("tmp");
        {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(&json)?;
            f.sync_all()?;
        }
        fs::rename(tmp, path)
    }

    pub fn load(path: &Path) -> io::Result<Manifest> {
        let bytes = fs::read(path)?;
        serde_json::from_slice(&bytes).map_err(io::Error::other)
    }
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Hashes one file: whole-file BLAKE3 plus one hash per 1 MiB block.
pub fn hash_file(path: &Path) -> io::Result<FileEntry> {
    let mut f = fs::File::open(path)?;
    let mut whole = blake3::Hasher::new();
    let mut blocks = Vec::new();
    let mut buf = vec![0u8; BLOCK as usize];
    let mut size = 0u64;
    loop {
        let n = read_full(&mut f, &mut buf)?;
        if n == 0 {
            break;
        }
        whole.update(&buf[..n]);
        blocks.push(blake3::hash(&buf[..n]).to_hex().to_string());
        size += n as u64;
        if n < buf.len() {
            break;
        }
    }
    Ok(FileEntry {
        size,
        hash: whole.finalize().to_hex().to_string(),
        blocks,
    })
}

fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// Per-block hashes of a raw byte range of a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockManifest {
    pub offset: u64,
    pub len: u64,
    pub block_size: u64,
    pub blocks: Vec<String>,
}

impl BlockManifest {
    /// Hashes `[offset, offset + len)` of `dev` in `block_size` blocks.
    pub fn build(
        dev: &mut impl BlockDevice,
        offset: u64,
        len: u64,
        block_size: u64,
    ) -> Result<BlockManifest, IoError> {
        assert!(block_size > 0);
        crate::io::check_range(offset, len, dev.len())?;
        let mut blocks = Vec::with_capacity(len.div_ceil(block_size) as usize);
        let mut buf = vec![0u8; block_size as usize];
        let mut pos = 0;
        while pos < len {
            let n = (len - pos).min(block_size) as usize;
            dev.read_at(offset + pos, &mut buf[..n])?;
            blocks.push(blake3::hash(&buf[..n]).to_hex().to_string());
            pos += n as u64;
        }
        Ok(BlockManifest {
            offset,
            len,
            block_size,
            blocks,
        })
    }

    /// Indices of blocks that differ. Different shapes count as all blocks
    /// differing.
    pub fn differing_blocks(&self, other: &BlockManifest) -> Vec<u64> {
        if self.len != other.len || self.block_size != other.block_size {
            return (0..self.blocks.len().max(other.blocks.len()) as u64).collect();
        }
        self.blocks
            .iter()
            .zip(&other.blocks)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i as u64)
            .collect()
    }
}

/// Deterministic test data generator (xorshift64*), so a failed run can be
/// reproduced from its seed.
#[derive(Debug, Clone)]
pub struct TestRng(u64);

impl TestRng {
    pub fn new(seed: u64) -> Self {
        TestRng(seed ^ 0x9E37_79B9_7F4A_7C15 | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next_u64() % n }
    }
    pub fn fill(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let v = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
}

/// What [`fill_dir`] made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillReport {
    pub files: usize,
    pub bytes: u64,
}

/// Fills `root` with `count` files of pseudo-random content, at most
/// `budget` bytes in total, in nested folders, including empty files,
/// non-ASCII names and files that span several 1 MiB blocks.
pub fn fill_dir(root: &Path, count: usize, budget: u64, seed: u64) -> io::Result<FillReport> {
    let mut rng = TestRng::new(seed);
    let mut bytes = 0u64;
    let names = ["data", "fichier", "файл", "ファイル", "dátá"];
    let mut buf = Vec::new();
    for i in 0..count {
        let depth = rng.below(4);
        let mut dir = root.to_path_buf();
        for d in 0..depth {
            dir.push(format!("dir{}-{}", d, rng.below(6)));
        }
        fs::create_dir_all(&dir)?;
        let roll = rng.below(100);
        let mut size = match roll {
            0..=4 => 0,
            5..=44 => rng.below(4096),
            45..=84 => 4096 + rng.below(256 * 1024),
            85..=96 => 256 * 1024 + rng.below(2 * MIB),
            _ => 2 * MIB + rng.below(6 * MIB),
        };
        let left = budget.saturating_sub(bytes);
        let remaining_files = (count - i) as u64;
        size = size.min(left / remaining_files.max(1) * 4).min(left);
        let name = format!("{}-{i:05}.bin", names[i % names.len()]);
        let path: PathBuf = dir.join(name);
        buf.resize(size as usize, 0);
        rng.fill(&mut buf);
        let mut f = fs::File::create(&path)?;
        f.write_all(&buf)?;
        f.sync_all()?;
        bytes += size;
    }
    Ok(FillReport { files: count, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::MemDisk;

    #[test]
    fn fill_then_manifest_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let rep = fill_dir(dir.path(), 200, 8 * MIB, 42).unwrap();
        assert_eq!(rep.files, 200);
        assert!(rep.bytes <= 8 * MIB);
        let m = Manifest::build(dir.path()).unwrap();
        assert_eq!(m.files.len(), 200);
        assert_eq!(m.total_bytes(), rep.bytes);
        let saved = dir
            .path()
            .join("..")
            .join(format!("m-{}.json", std::process::id()));
        m.save(&saved).unwrap();
        let back = Manifest::load(&saved).unwrap();
        fs::remove_file(&saved).unwrap();
        assert_eq!(m, back);
        assert!(m.compare(&Manifest::build(dir.path()).unwrap()).is_empty());
    }

    #[test]
    fn fill_is_deterministic() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        fill_dir(a.path(), 50, 2 * MIB, 7).unwrap();
        fill_dir(b.path(), 50, 2 * MIB, 7).unwrap();
        let ma = Manifest::build(a.path()).unwrap();
        let mb = Manifest::build(b.path()).unwrap();
        assert!(ma.compare(&mb).is_empty());
    }

    #[test]
    fn manifest_detects_flipped_bit() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("big.bin");
        let mut data = vec![0u8; (3 * MIB + 17) as usize];
        TestRng::new(1).fill(&mut data);
        fs::write(&p, &data).unwrap();
        fs::write(dir.path().join("small.bin"), b"abc").unwrap();
        let before = Manifest::build(dir.path()).unwrap();

        data[(2 * MIB + 5) as usize] ^= 0x04; // one bit in block 2
        fs::write(&p, &data).unwrap();
        let after = Manifest::build(dir.path()).unwrap();
        assert_eq!(
            before.compare(&after),
            vec![Mismatch::Content {
                path: "big.bin".into(),
                first_bad_block: 2
            }]
        );

        fs::remove_file(dir.path().join("small.bin")).unwrap();
        fs::write(dir.path().join("new.bin"), b"x").unwrap();
        let after = Manifest::build(dir.path()).unwrap();
        let diffs = before.compare(&after);
        assert!(diffs.contains(&Mismatch::Missing("small.bin".into())));
        assert!(diffs.contains(&Mismatch::Extra("new.bin".into())));
    }

    #[test]
    fn block_manifest_detects_flipped_bit() {
        let mut d = MemDisk::new(4 * MIB, 512);
        let mut data = vec![0u8; (4 * MIB) as usize];
        TestRng::new(3).fill(&mut data);
        d.poke(0, &data);
        let before = BlockManifest::build(&mut d, MIB, 2 * MIB, BLOCK).unwrap();
        d.poke(MIB + MIB + 9, &[data[(2 * MIB + 9) as usize] ^ 1]);
        let after = BlockManifest::build(&mut d, MIB, 2 * MIB, BLOCK).unwrap();
        assert_eq!(before.differing_blocks(&after), vec![1]);
    }
}
