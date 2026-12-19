//! Every string the window shows, in one place for later translation.
//! Sentences about disks themselves are in `ferrodisk_core::text`.

pub const WINDOW_TITLE: &str = "Ferrodisk";
pub const APPLY: &str = "Apply";
pub const DISCARD: &str = "Discard";
pub const UNDO: &str = "Undo";
pub const REFRESH: &str = "Refresh";
pub const PENDING_NONE: &str = "No pending changes";
pub const LOADING: &str = "Reading disks…";
pub const NO_DISKS: &str = "No disks found.";
pub const PROPERTIES: &str = "Properties";
pub const NOTHING_SELECTED: &str = "Select a disk or partition to see its details.";
pub const UNALLOCATED: &str = "Unallocated";
pub const COMING_LATER: &str = "Not available in this version yet.";

pub const COL_DISK: &str = "Disk";
pub const COL_MODEL: &str = "Model";
pub const COL_BUS: &str = "Connection";
pub const COL_SIZE: &str = "Size";
pub const COL_STYLE: &str = "Table";

pub fn pending(n: usize) -> String {
    match n {
        0 => PENDING_NONE.to_string(),
        1 => "1 pending change".to_string(),
        n => format!("{n} pending changes"),
    }
}

/// Sidebar groups and their actions, with the phase that builds each one.
pub const SIDEBAR: &[(&str, &[(&str, u8)])] = &[
    (
        "Partition",
        &[
            ("Create", 2),
            ("Delete", 2),
            ("Format", 2),
            ("Resize or move", 3),
            ("Merge", 3),
            ("Split", 3),
            ("Change letter", 2),
            ("Change label", 2),
        ],
    ),
    (
        "Disk",
        &[
            ("Initialise", 2),
            ("Convert MBR / GPT", 3),
            ("Wipe", 2),
            ("Surface test", 6),
        ],
    ),
    ("Clone", &[("Clone disk", 4), ("Move Windows to a new disk", 4)]),
    (
        "Recovery",
        &[("Find lost partitions", 7), ("Recover deleted files", 7)],
    ),
    ("Health", &[("Disk health", 6), ("Benchmark", 6)]),
    (
        "Free up",
        &[("Space analyser", 8), ("Large files", 8), ("Duplicates", 8)],
    ),
    (
        "Tools",
        &[("BitLocker", 8), ("Virtual disks", 8), ("Bootable media", 5)],
    ),
];
