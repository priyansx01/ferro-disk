//! Temporary files, previewed before anything is deleted.
//!
//! [`preview`] lists candidates under the given temp folders that haven't
//! changed for a while (a program may still be writing newer ones).
//! [`clean`] deletes only paths from that preview the user kept ticked, and
//! only if each is still inside one of the temp folders and still old
//! enough; files in use are skipped and reported, never forced.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    pub path: PathBuf,
    pub bytes: u64,
}

fn old_enough(p: &Path, min_age: Duration) -> Option<u64> {
    let m = std::fs::symlink_metadata(p).ok()?;
    if !m.is_file() {
        return None;
    }
    let age = SystemTime::now()
        .duration_since(m.modified().ok()?)
        .unwrap_or_default();
    (age >= min_age).then_some(m.len())
}

fn collect(dir: &Path, min_age: Duration, out: &mut Vec<Candidate>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if m.file_type().is_symlink() {
            continue;
        }
        if m.is_dir() {
            collect(&p, min_age, out);
        } else if let Some(bytes) = old_enough(&p, min_age) {
            out.push(Candidate { path: p, bytes });
        }
    }
}

/// Files under `roots` not changed for `min_age`.
pub fn preview(roots: &[PathBuf], min_age: Duration) -> Vec<Candidate> {
    let mut v = Vec::new();
    for r in roots {
        collect(r, min_age, &mut v);
    }
    v.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.path.cmp(&b.path)));
    v
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Cleaned {
    pub deleted: u64,
    pub bytes: u64,
    /// Not deleted, with why.
    pub skipped: Vec<(PathBuf, String)>,
}

/// Deletes the `ticked` files, re-checking each one first.
pub fn clean(roots: &[PathBuf], ticked: &[PathBuf], min_age: Duration) -> Cleaned {
    let mut r = Cleaned::default();
    let roots: Vec<PathBuf> = roots.iter().filter_map(|x| x.canonicalize().ok()).collect();
    for p in ticked {
        let Ok(c) = p.canonicalize() else {
            r.skipped.push((p.clone(), "it is no longer there".into()));
            continue;
        };
        if !roots.iter().any(|root| c.starts_with(root) && c != *root) {
            r.skipped
                .push((p.clone(), "it isn't inside a temporary folder".into()));
            continue;
        }
        let Some(bytes) = old_enough(&c, min_age) else {
            r.skipped.push((
                p.clone(),
                "it changed recently, so a program may be using it".into(),
            ));
            continue;
        };
        match std::fs::remove_file(&c) {
            Ok(()) => {
                r.deleted += 1;
                r.bytes += bytes;
            }
            Err(e) => r
                .skipped
                .push((p.clone(), format!("it couldn't be deleted ({e})"))),
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_then_clean_only_what_was_ticked() {
        let d = tempfile::tempdir().unwrap();
        let temp = d.path().join("Temp");
        std::fs::create_dir_all(temp.join("sub")).unwrap();
        std::fs::write(temp.join("a.tmp"), vec![1u8; 100]).unwrap();
        std::fs::write(temp.join("sub/b.tmp"), vec![1u8; 50]).unwrap();
        let outside = d.path().join("keep.txt");
        std::fs::write(&outside, b"mine").unwrap();
        let roots = vec![temp.clone()];
        let p = preview(&roots, Duration::ZERO);
        assert_eq!(p.len(), 2);
        // Only a.tmp ticked, plus a path outside the temp folder.
        let r = clean(&roots, &[temp.join("a.tmp"), outside.clone()], Duration::ZERO);
        assert_eq!((r.deleted, r.bytes), (1, 100));
        assert!(
            outside.exists(),
            "a file outside the temp folder is never deleted"
        );
        assert!(temp.join("sub/b.tmp").exists(), "an unticked file stays");
        assert_eq!(r.skipped.len(), 1);
        // Recent files are kept even if ticked.
        let r = clean(&roots, &[temp.join("sub/b.tmp")], Duration::from_secs(3600));
        assert_eq!(r.deleted, 0);
        assert!(temp.join("sub/b.tmp").exists());
    }
}
