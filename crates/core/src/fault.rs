//! Fault injection for tests: a device wrapper that "loses power" after a
//! set number of writes, optionally tearing the last one.

use crate::io::{BlockDevice, BlockWrite, IoError, WriteProof};

/// Wraps a device and fails every write after the first `writes_left`.
/// With `tear`, the failing write lands half-way (its first half is
/// written, rounded down to a whole sector), like a power cut mid-write.
#[derive(Debug, Clone)]
pub struct FaultyDisk<D> {
    inner: D,
    writes_left: u64,
    tear: bool,
    tripped: bool,
}

impl<D: BlockWrite> FaultyDisk<D> {
    pub fn new(inner: D, writes_left: u64, tear: bool) -> Self {
        FaultyDisk {
            inner,
            writes_left,
            tear,
            tripped: false,
        }
    }

    pub fn tripped(&self) -> bool {
        self.tripped
    }

    pub fn into_inner(self) -> D {
        self.inner
    }
}

impl<D: BlockWrite> BlockDevice for FaultyDisk<D> {
    fn len(&self) -> u64 {
        self.inner.len()
    }
    fn logical_sector_size(&self) -> u32 {
        self.inner.logical_sector_size()
    }
    fn physical_sector_size(&self) -> u32 {
        self.inner.physical_sector_size()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), IoError> {
        self.inner.read_at(offset, buf)
    }
}

impl<D: BlockWrite> BlockWrite for FaultyDisk<D> {
    fn write_at(&mut self, proof: &WriteProof, offset: u64, buf: &[u8]) -> Result<(), IoError> {
        if self.tripped {
            return Err(IoError::Injected("device is gone".into()));
        }
        if self.writes_left == 0 {
            self.tripped = true;
            if self.tear {
                let ss = self.inner.logical_sector_size() as usize;
                let half = buf.len() / 2 / ss * ss;
                if half > 0 {
                    self.inner.write_at(proof, offset, &buf[..half])?;
                }
            }
            return Err(IoError::Injected(format!("power cut at byte {offset}")));
        }
        self.writes_left -= 1;
        self.inner.write_at(proof, offset, buf)
    }
    fn flush(&mut self, proof: &WriteProof) -> Result<(), IoError> {
        if self.tripped {
            return Err(IoError::Injected("device is gone".into()));
        }
        self.inner.flush(proof)
    }
}
