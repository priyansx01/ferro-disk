//! Text output for the `ferrodisk` command line.

use ferrodisk_core::model::{DiskInfo, Segment, Snapshot};
use ferrodisk_core::units::Bytes;
use std::fmt::Write;

fn cell(s: &str, w: usize) -> String {
    let mut t: String = s.chars().take(w).collect();
    let n = t.chars().count();
    t.extend(std::iter::repeat_n(' ', w - n));
    t
}

/// One disk as a table.
pub fn render_disk(d: &DiskInfo) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Disk {}  {}  {}  {}  {}{}",
        d.number,
        if d.model.is_empty() {
            "(no model name)"
        } else {
            &d.model
        },
        if d.bus.is_empty() { "?" } else { &d.bus },
        Bytes(d.size),
        d.style.name(),
        if d.logical_sector != 512 {
            format!("  {}-byte sectors", d.logical_sector)
        } else {
            String::new()
        }
    );
    let _ = writeln!(
        out,
        "  {} {} {} {} {} {} {} Used",
        cell("#", 3),
        cell("Start", 10),
        cell("Size", 10),
        cell("Type", 20),
        cell("File system", 16),
        cell("Label", 14),
        cell("Mounted", 8),
    );
    for seg in d.segments() {
        match seg {
            Segment::Partition(i) => {
                let p = &d.partitions[i];
                let used = match (p.used_bytes, p.fs_bytes) {
                    (Some(u), Some(t)) if t > 0 => format!("{} ({}%)", Bytes(u), u * 100 / t),
                    (Some(u), _) => Bytes(u).to_string(),
                    _ => String::new(),
                };
                let mut ty = p.type_name.clone();
                if p.logical {
                    ty.push_str(" (logical)");
                }
                if p.active {
                    ty.push_str(" *");
                }
                let _ = writeln!(
                    out,
                    "  {} {} {} {} {} {} {} {}",
                    cell(&p.number.to_string(), 3),
                    cell(&Bytes(p.start).to_string(), 10),
                    cell(&Bytes(p.len).to_string(), 10),
                    cell(&ty, 20),
                    cell(&p.fs, 16),
                    cell(&p.label, 14),
                    cell(&p.mounts.join(" "), 8),
                    used
                );
            }
            Segment::Free { start, len } => {
                let _ = writeln!(
                    out,
                    "  {} {} {} Unallocated",
                    cell("-", 3),
                    cell(&Bytes(start).to_string(), 10),
                    cell(&Bytes(len).to_string(), 10),
                );
            }
        }
    }
    for n in &d.notes {
        let _ = writeln!(out, "  Note: {n}");
    }
    out.lines().map(str::trim_end).collect::<Vec<_>>().join("\n") + "\n"
}

/// A whole snapshot.
pub fn render_snapshot(s: &Snapshot) -> String {
    let mut out = String::new();
    for d in &s.disks {
        out.push_str(&render_disk(d));
        out.push('\n');
    }
    for e in &s.errors {
        let _ = writeln!(out, "Couldn't read: {e}");
    }
    if s.disks.is_empty() && s.errors.is_empty() {
        out.push_str("No disks found.\n");
    }
    out
}
