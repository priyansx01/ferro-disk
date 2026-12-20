//! Where the space went.
//!
//! The walk never follows symbolic links or junctions (they would count
//! space twice, or loop), and folders it can't read are listed with the
//! reason instead of stopping the walk.

use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Node {
    pub path: PathBuf,
    pub bytes: u64,
    pub files: u64,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Walk {
    pub largest: Vec<(PathBuf, u64)>,
    /// Folders that couldn't be read, with the reason.
    pub skipped: Vec<(PathBuf, String)>,
}

/// Sizes under `root`, keeping the `top` largest files.
pub fn walk(root: &Path, top: usize) -> (Node, Walk) {
    let mut w = Walk::default();
    let n = walk_dir(root, top, &mut w);
    w.largest.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    w.largest.truncate(top);
    (n, w)
}

fn walk_dir(dir: &Path, top: usize, w: &mut Walk) -> Node {
    let mut node = Node {
        path: dir.to_path_buf(),
        bytes: 0,
        files: 0,
        children: Vec::new(),
    };
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            w.skipped.push((dir.to_path_buf(), e.to_string()));
            return node;
        }
    };
    for e in entries.flatten() {
        let Ok(meta) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        let ft = meta.file_type();
        if ft.is_symlink() || is_reparse(&meta) {
            continue;
        }
        if ft.is_dir() {
            let c = walk_dir(&e.path(), top, w);
            node.bytes += c.bytes;
            node.files += c.files;
            node.children.push(c);
        } else if ft.is_file() {
            node.bytes += meta.len();
            node.files += 1;
            w.largest.push((e.path(), meta.len()));
            if w.largest.len() > top * 4 + 64 {
                w.largest.sort_by_key(|e| std::cmp::Reverse(e.1));
                w.largest.truncate(top);
            }
        }
    }
    node.children.sort_by_key(|c| std::cmp::Reverse(c.bytes));
    node
}

#[cfg(windows)]
fn is_reparse(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
}

#[cfg(not(windows))]
fn is_reparse(_m: &std::fs::Metadata) -> bool {
    false
}

/// One rectangle of a treemap.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Rect {
    pub index: usize,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

fn worst(row: &[f64], side: f64) -> f64 {
    let s: f64 = row.iter().sum();
    let (mx, mn) = row
        .iter()
        .fold((0f64, f64::MAX), |(a, b), &v| (a.max(v), b.min(v)));
    if s <= 0.0 || mn <= 0.0 {
        return f64::MAX;
    }
    ((side * side * mx) / (s * s)).max((s * s) / (side * side * mn))
}

/// Squarified treemap of `sizes` (sorted largest first gives the best
/// shapes) in a `w` by `h` box. Each area is proportional to its size.
pub fn treemap(sizes: &[u64], w: f64, h: f64) -> Vec<Rect> {
    let total: f64 = sizes.iter().map(|&s| s as f64).sum();
    if total <= 0.0 || w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let scale = w * h / total;
    let items: Vec<(usize, f64)> = sizes
        .iter()
        .enumerate()
        .filter(|(_, s)| **s > 0)
        .map(|(i, &s)| (i, s as f64 * scale))
        .collect();
    let (mut x, mut y, mut bw, mut bh) = (0.0, 0.0, w, h);
    let mut out = Vec::new();
    let mut i = 0;
    while i < items.len() {
        let side = bw.min(bh);
        let mut row = vec![items[i].1];
        let mut j = i + 1;
        while j < items.len() {
            let mut next = row.clone();
            next.push(items[j].1);
            if worst(&next, side) > worst(&row, side) {
                break;
            }
            row = next;
            j += 1;
        }
        let s: f64 = row.iter().sum();
        if bw >= bh {
            // A column on the left.
            let cw = s / bh;
            let mut cy = y;
            for (k, a) in row.iter().enumerate() {
                let rh = a / cw;
                out.push(Rect {
                    index: items[i + k].0,
                    x,
                    y: cy,
                    w: cw,
                    h: rh,
                });
                cy += rh;
            }
            x += cw;
            bw -= cw;
        } else {
            let rh = s / bw;
            let mut cx = x;
            for (k, a) in row.iter().enumerate() {
                let rw = a / rh;
                out.push(Rect {
                    index: items[i + k].0,
                    x: cx,
                    y,
                    w: rw,
                    h: rh,
                });
                cx += rw;
            }
            y += rh;
            bh -= rh;
        }
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_counts_sizes_and_largest() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("a/b")).unwrap();
        std::fs::write(d.path().join("a/big.bin"), vec![0u8; 5000]).unwrap();
        std::fs::write(d.path().join("a/b/small.txt"), b"hi").unwrap();
        std::fs::write(d.path().join("top.bin"), vec![0u8; 100]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.path().join("a"), d.path().join("loop")).unwrap();
        let (n, w) = walk(d.path(), 2);
        assert_eq!((n.bytes, n.files), (5102, 3), "the symlink isn't followed");
        assert_eq!(w.largest[0].1, 5000);
        assert_eq!(w.largest.len(), 2);
        assert_eq!(n.children[0].path, d.path().join("a"));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cant_be_read_is_listed_and_the_walk_goes_on() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let locked = d.path().join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(locked.join("x.bin"), vec![0u8; 64]).unwrap();
        std::fs::write(d.path().join("open.bin"), vec![0u8; 10]).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let denied = std::fs::read_dir(&locked).is_err();
        let (n, w) = walk(d.path(), 5);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        if denied {
            assert_eq!((n.bytes, n.files), (10, 1));
            assert_eq!(w.skipped.len(), 1, "{:?}", w.skipped);
            assert_eq!(w.skipped[0].0, locked);
            assert!(!w.skipped[0].1.is_empty(), "a reason is given");
        } else {
            // Running as root: permissions don't stop the walk.
            assert_eq!((n.bytes, n.files), (74, 2));
            assert!(w.skipped.is_empty());
        }
    }

    #[test]
    fn treemap_areas_are_proportional_and_fill_the_box() {
        let sizes = [600u64, 300, 50, 50];
        let r = treemap(&sizes, 100.0, 50.0);
        assert_eq!(r.len(), 4);
        let area: f64 = r.iter().map(|x| x.w * x.h).sum();
        assert!((area - 5000.0).abs() < 1e-6);
        for x in &r {
            let want = sizes[x.index] as f64 / 1000.0 * 5000.0;
            assert!((x.w * x.h - want).abs() < 1e-6);
            assert!(x.x >= -1e-9 && x.y >= -1e-9 && x.x + x.w <= 100.0 + 1e-6 && x.y + x.h <= 50.0 + 1e-6);
        }
    }
}
