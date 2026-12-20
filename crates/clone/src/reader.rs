//! `Read + Seek` over a range of a block device, for parsers that want
//! `std::io`. Reads are rounded out to whole sectors, because raw disks
//! and volumes on Windows only accept sector-aligned reads.

use ferrodisk_core::io::BlockDevice;
use std::io::{self, Read, Seek, SeekFrom};

#[derive(Debug)]
pub struct RangeReader<'d, D: BlockDevice + ?Sized> {
    dev: &'d mut D,
    base: u64,
    len: u64,
    pos: u64,
}

impl<'d, D: BlockDevice + ?Sized> RangeReader<'d, D> {
    /// Reads `[base, base + len)` of `dev`.
    pub fn new(dev: &'d mut D, base: u64, len: u64) -> Self {
        RangeReader {
            dev,
            base,
            len,
            pos: 0,
        }
    }
}

impl<D: BlockDevice + ?Sized> Read for RangeReader<'_, D> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(self.len - self.pos).min(4 << 20);
        let ss = self.dev.logical_sector_size() as u64;
        let abs = self.base + self.pos;
        let start = abs / ss * ss;
        let end = (abs + n).div_ceil(ss) * ss;
        let end = end.min(self.dev.len());
        let mut tmp = vec![0u8; (end - start) as usize];
        self.dev
            .read_at(start, &mut tmp)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let o = (abs - start) as usize;
        let n = n.min(end - abs) as usize;
        buf[..n].copy_from_slice(&tmp[o..o + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl<D: BlockDevice + ?Sized> Seek for RangeReader<'_, D> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let new = match pos {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::End(d) => self.len as i128 + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if new < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = new as u64;
        Ok(self.pos)
    }
}
