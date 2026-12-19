//! Clone on Windows: sources (the disk itself, or shadow copies of its
//! mounted volumes for a live clone) for the platform-free clone engine.

use crate::query::volume_extents;
use crate::raw::RawDisk;
use crate::vss::{self, Snapshot};
use crate::{Result, volumes};
use ferrodisk_clone::engine::Sources;
use ferrodisk_core::io::BlockDevice;
use ferrodisk_core::plan::{Layout, PartId};
use std::collections::HashMap;

/// Reads partitions from snapshots where there are any, else from the disk.
#[derive(Debug)]
pub struct WinSources {
    disk: RawDisk,
    snaps: HashMap<PartId, (Snapshot, RawDisk)>,
}

impl WinSources {
    /// Reads straight from the disk (the source's volumes should be idle).
    pub fn offline(disk_path: &str) -> Result<WinSources> {
        Ok(WinSources {
            disk: RawDisk::open_read(disk_path)?,
            snaps: HashMap::new(),
        })
    }

    /// Takes a shadow copy of every mounted volume on the disk, so a clone
    /// sees each as it was at this moment while Windows keeps running.
    pub fn live(disk_path: &str, disk_number: u32, layout: &Layout) -> Result<WinSources> {
        let disk = RawDisk::open_read(disk_path)?;
        let sector = disk.logical_sector_size();
        let mut snaps = HashMap::new();
        for v in volumes::list()? {
            let Ok(ext) = volume_extents(&v.guid_path) else {
                continue;
            };
            let [x] = ext.as_slice() else {
                continue;
            };
            if x.disk != disk_number {
                continue;
            }
            let Some(p) = layout.parts.iter().find(|p| p.start == x.offset) else {
                continue;
            };
            let snap = vss::create(&v.guid_path)?;
            let dev = RawDisk::open_volume_device(&snap.device, sector)?;
            tracing::info!(part = p.id, device = %snap.device, "shadow copy made");
            snaps.insert(p.id, (snap, dev));
        }
        Ok(WinSources { disk, snaps })
    }

    /// Partitions read from a shadow copy.
    pub fn snapshotted(&self) -> Vec<PartId> {
        self.snaps.keys().copied().collect()
    }
}

impl Sources for WinSources {
    fn source(&mut self, id: PartId, disk_offset: u64, _len: u64) -> (&mut dyn BlockDevice, u64) {
        match self.snaps.get_mut(&id) {
            Some((_, dev)) => (dev, 0),
            None => (&mut self.disk, disk_offset),
        }
    }
    fn disk(&mut self) -> &mut dyn BlockDevice {
        &mut self.disk
    }
}
