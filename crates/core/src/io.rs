//! Block-device traits.
//!
//! Reading is open to anyone. Writing goes through [`BlockWrite`], whose
//! methods need a [`WriteProof`]. Only the safety guard can make a proof
//! (its constructor is private to this crate), and it hands one only to
//! [`crate::guard::SafeWriter`]. So no code outside `SafeWriter` can write a
//! sector, even though back ends such as `ferrodisk-win` implement the trait.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Errors from a block device.
#[derive(Debug, thiserror::Error)]
pub enum IoError {
    #[error(
        "read or write at byte {offset} for {len} bytes goes past the end of the disk ({device_len} bytes)"
    )]
    OutOfRange { offset: u64, len: u64, device_len: u64 },
    #[error("access at byte {offset} for {len} bytes is not aligned to the {sector}-byte sector size")]
    Unaligned { offset: u64, len: u64, sector: u32 },
    #[error("{context}: {source}")]
    Os {
        context: String,
        #[source]
        source: std::io::Error,
    },
    /// Raised by test devices that simulate a crash or a failing disk.
    #[error("injected fault: {0}")]
    Injected(String),
}

impl IoError {
    pub fn os(context: impl Into<String>, source: std::io::Error) -> Self {
        IoError::Os {
            context: context.into(),
            source,
        }
    }
}

/// Proof that the safety guard authorised a write. It has no public
/// constructor; see the module docs.
#[derive(Debug)]
pub struct WriteProof {
    _private: (),
}

impl WriteProof {
    pub(crate) fn new() -> Self {
        WriteProof { _private: () }
    }
}

/// A disk-like device that can be read at byte offsets.
pub trait BlockDevice {
    /// Size in bytes.
    fn len(&self) -> u64;
    /// Whether the device has no bytes at all.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Logical sector size in bytes (usually 512 or 4096).
    fn logical_sector_size(&self) -> u32;
    /// Physical sector size in bytes; defaults to the logical size.
    fn physical_sector_size(&self) -> u32 {
        self.logical_sector_size()
    }
    /// Reads exactly `buf.len()` bytes at `offset`.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), IoError>;
}

/// A device that can be written. Every call needs a [`WriteProof`], which
/// only [`crate::guard::SafeWriter`] holds.
pub trait BlockWrite: BlockDevice {
    fn write_at(&mut self, proof: &WriteProof, offset: u64, buf: &[u8]) -> Result<(), IoError>;
    /// Makes previous writes durable (write-through on real disks).
    fn flush(&mut self, proof: &WriteProof) -> Result<(), IoError>;
}

/// Checks that `[offset, offset + len)` lies inside a device of `device_len`
/// bytes.
pub fn check_range(offset: u64, len: u64, device_len: u64) -> Result<(), IoError> {
    match offset.checked_add(len) {
        Some(end) if end <= device_len => Ok(()),
        _ => Err(IoError::OutOfRange {
            offset,
            len,
            device_len,
        }),
    }
}

/// An in-memory disk. Used by the simulator and by tests; it is RAM, so
/// writing it can never touch real storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemDisk {
    data: Vec<u8>,
    sector: u32,
}

impl MemDisk {
    pub fn new(len: u64, sector: u32) -> Self {
        assert!(sector.is_power_of_two() && sector >= 512, "bad sector size");
        assert!(len.is_multiple_of(sector as u64), "length must be whole sectors");
        MemDisk {
            data: vec![0; usize::try_from(len).expect("disk too large for memory")],
            sector,
        }
    }

    pub fn from_bytes(data: Vec<u8>, sector: u32) -> Self {
        assert!(
            (data.len() as u64).is_multiple_of(sector as u64),
            "length must be whole sectors"
        );
        MemDisk { data, sector }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// Loads a sparse fixture (`FDFX` format, see
    /// `crates/pt/tests/fixtures/sparse.py`): a disk image with only its
    /// non-zero sectors stored.
    pub fn from_fixture(bytes: &[u8]) -> Result<Self, String> {
        let rd = |o: usize, n: usize| -> Result<&[u8], String> {
            bytes
                .get(o..o + n)
                .ok_or_else(|| "fixture is truncated".to_string())
        };
        if rd(0, 4)? != b"FDFX" {
            return Err("not an FDFX fixture".into());
        }
        let u32_at =
            |o| -> Result<u32, String> { Ok(u32::from_le_bytes(rd(o, 4)?.try_into().map_err(|_| "bad")?)) };
        let u64_at =
            |o| -> Result<u64, String> { Ok(u64::from_le_bytes(rd(o, 8)?.try_into().map_err(|_| "bad")?)) };
        if u32_at(4)? != 1 {
            return Err("unknown fixture version".into());
        }
        let len = u64_at(8)?;
        let sector = u32_at(16)?;
        let count = u32_at(20)? as usize;
        let mut d = MemDisk::new(len, sector);
        let mut o = 24;
        for _ in 0..count {
            let lba = u64_at(o)?;
            let data = rd(o + 8, sector as usize)?;
            check_range(lba * sector as u64, sector as u64, len).map_err(|e| e.to_string())?;
            d.poke(lba * sector as u64, data);
            o += 8 + sector as usize;
        }
        Ok(d)
    }

    /// Test setup only: fills bytes without the guard. Allowed because a
    /// `MemDisk` is RAM.
    pub fn poke(&mut self, offset: u64, buf: &[u8]) {
        let o = offset as usize;
        self.data[o..o + buf.len()].copy_from_slice(buf);
    }
}

impl BlockDevice for MemDisk {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }
    fn logical_sector_size(&self) -> u32 {
        self.sector
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), IoError> {
        check_range(offset, buf.len() as u64, self.len())?;
        let o = offset as usize;
        buf.copy_from_slice(&self.data[o..o + buf.len()]);
        Ok(())
    }
}

impl BlockWrite for MemDisk {
    fn write_at(&mut self, _proof: &WriteProof, offset: u64, buf: &[u8]) -> Result<(), IoError> {
        check_range(offset, buf.len() as u64, self.len())?;
        let o = offset as usize;
        self.data[o..o + buf.len()].copy_from_slice(buf);
        Ok(())
    }
    fn flush(&mut self, _proof: &WriteProof) -> Result<(), IoError> {
        Ok(())
    }
}

/// A disk image in a regular file. Platform-free, used for test images and
/// sample fixtures.
#[derive(Debug)]
pub struct FileDisk {
    file: File,
    path: PathBuf,
    len: u64,
    sector: u32,
}

impl FileDisk {
    /// Opens an existing image read-only.
    pub fn open(path: &Path, sector: u32) -> Result<Self, IoError> {
        Self::open_inner(path, sector, false)
    }

    /// Opens an existing image for reading and (guarded) writing.
    pub fn open_rw(path: &Path, sector: u32) -> Result<Self, IoError> {
        Self::open_inner(path, sector, true)
    }

    /// Creates a zero-filled (sparse where the OS allows) image of `len` bytes.
    pub fn create(path: &Path, len: u64, sector: u32) -> Result<Self, IoError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| IoError::os(format!("create image {}", path.display()), e))?;
        file.set_len(len)
            .map_err(|e| IoError::os(format!("size image {}", path.display()), e))?;
        Ok(FileDisk {
            file,
            path: path.to_path_buf(),
            len,
            sector,
        })
    }

    fn open_inner(path: &Path, sector: u32, write: bool) -> Result<Self, IoError> {
        let file = OpenOptions::new()
            .read(true)
            .write(write)
            .open(path)
            .map_err(|e| IoError::os(format!("open image {}", path.display()), e))?;
        let len = file
            .metadata()
            .map_err(|e| IoError::os(format!("stat image {}", path.display()), e))?
            .len();
        Ok(FileDisk {
            file,
            path: path.to_path_buf(),
            len,
            sector,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl BlockDevice for FileDisk {
    fn len(&self) -> u64 {
        self.len
    }
    fn logical_sector_size(&self) -> u32 {
        self.sector
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), IoError> {
        check_range(offset, buf.len() as u64, self.len)?;
        self.file
            .seek(SeekFrom::Start(offset))
            .and_then(|_| self.file.read_exact(buf))
            .map_err(|e| IoError::os(format!("read {}", self.path.display()), e))
    }
}

impl BlockWrite for FileDisk {
    fn write_at(&mut self, _proof: &WriteProof, offset: u64, buf: &[u8]) -> Result<(), IoError> {
        check_range(offset, buf.len() as u64, self.len)?;
        self.file
            .seek(SeekFrom::Start(offset))
            .and_then(|_| self.file.write_all(buf))
            .map_err(|e| IoError::os(format!("write {}", self.path.display()), e))
    }
    fn flush(&mut self, _proof: &WriteProof) -> Result<(), IoError> {
        self.file
            .sync_data()
            .map_err(|e| IoError::os(format!("flush {}", self.path.display()), e))
    }
}

impl<T: BlockDevice + ?Sized> BlockDevice for &mut T {
    fn len(&self) -> u64 {
        (**self).len()
    }
    fn logical_sector_size(&self) -> u32 {
        (**self).logical_sector_size()
    }
    fn physical_sector_size(&self) -> u32 {
        (**self).physical_sector_size()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), IoError> {
        (**self).read_at(offset, buf)
    }
}

impl<T: BlockWrite + ?Sized> BlockWrite for &mut T {
    fn write_at(&mut self, proof: &WriteProof, offset: u64, buf: &[u8]) -> Result<(), IoError> {
        (**self).write_at(proof, offset, buf)
    }
    fn flush(&mut self, proof: &WriteProof) -> Result<(), IoError> {
        (**self).flush(proof)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_disk_rejects_out_of_range() {
        let mut d = MemDisk::new(4096, 512);
        let mut buf = [0u8; 512];
        assert!(d.read_at(3584, &mut buf).is_ok());
        assert!(matches!(
            d.read_at(3585, &mut buf),
            Err(IoError::OutOfRange { .. })
        ));
        assert!(matches!(
            d.read_at(u64::MAX, &mut buf),
            Err(IoError::OutOfRange { .. })
        ));
    }

    #[test]
    fn file_disk_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("img.bin");
        let mut d = FileDisk::create(&p, 1 << 20, 512).unwrap();
        let proof = WriteProof::new();
        d.write_at(&proof, 4096, b"hello").unwrap();
        d.flush(&proof).unwrap();
        let mut back = [0u8; 5];
        d.read_at(4096, &mut back).unwrap();
        assert_eq!(&back, b"hello");
        assert_eq!(d.len(), 1 << 20);
    }
}
