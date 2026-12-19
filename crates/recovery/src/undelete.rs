//! Deleted files on NTFS.
//!
//! Deleting a file on NTFS marks its MFT record as no longer in use; the
//! record keeps the file's name, size and where its data was, until NTFS
//! reuses it. Ferrodisk lists such records and copies their data out. If
//! the clusters have been reused since, the copy holds whatever is there
//! now, so each file says whether its clusters are still free.

use ferrodisk_clone::reader::RangeReader;
use ferrodisk_core::io::BlockDevice;
use ntfs::{KnownNtfsFileRecordNumber, Ntfs, NtfsFileFlags, NtfsReadSeek};
use serde::Serialize;
use std::io::Write;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Deleted {
    pub record: u64,
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum UndeleteError {
    #[error("The volume's NTFS structures couldn't be read: {0}")]
    Ntfs(String),
    #[error("Writing the recovered file failed: {0}")]
    Write(#[from] std::io::Error),
    #[error(
        "Recovered files must go to a different disk than the one being recovered, so they can't overwrite what is still to be found."
    )]
    SameDisk,
}

/// Recovered files go to another disk: writing them to the disk being
/// recovered could overwrite the very clusters still to be read.
/// `dest_disks` are the disks the destination folder's volume lives on.
pub fn check_destination(source_disk: u32, dest_disks: &[u32]) -> Result<(), UndeleteError> {
    if dest_disks.is_empty() || dest_disks.contains(&source_disk) {
        return Err(UndeleteError::SameDisk);
    }
    Ok(())
}

fn e(x: impl std::fmt::Display) -> UndeleteError {
    UndeleteError::Ntfs(x.to_string())
}

/// Lists deleted files on the NTFS volume at `[base, base + len)`.
pub fn list<D: BlockDevice + ?Sized>(
    dev: &mut D,
    base: u64,
    len: u64,
) -> Result<Vec<Deleted>, UndeleteError> {
    let mut rd = RangeReader::new(dev, base, len);
    let fs = Ntfs::new(&mut rd).map_err(e)?;
    let mft = fs
        .file(&mut rd, KnownNtfsFileRecordNumber::MFT as u64)
        .map_err(e)?;
    let item = mft
        .data(&mut rd, "")
        .ok_or_else(|| e("$MFT has no data"))?
        .map_err(e)?;
    let records = item.to_attribute().map_err(e)?.value_length() / fs.file_record_size() as u64;
    let mut out = Vec::new();
    // Records below 24 belong to NTFS itself.
    for n in 24..records {
        let Ok(f) = fs.file(&mut rd, n) else {
            continue; // never used, or damaged
        };
        if f.flags().contains(NtfsFileFlags::IN_USE) {
            continue;
        }
        let Some(Ok(name)) = f.name(&mut rd, None, None) else {
            continue;
        };
        let is_dir = f.is_directory();
        let size = match f.data(&mut rd, "") {
            Some(Ok(item)) => item.to_attribute().map(|a| a.value_length()).unwrap_or(0),
            _ => 0,
        };
        out.push(Deleted {
            record: n,
            name: name.name().to_string_lossy(),
            size,
            is_dir,
        });
    }
    Ok(out)
}

/// Copies deleted file `record`'s data into `out`.
pub fn recover<D: BlockDevice + ?Sized>(
    dev: &mut D,
    base: u64,
    len: u64,
    record: u64,
    out: &mut impl Write,
) -> Result<u64, UndeleteError> {
    let mut rd = RangeReader::new(dev, base, len);
    let fs = Ntfs::new(&mut rd).map_err(e)?;
    let f = fs.file(&mut rd, record).map_err(e)?;
    let item = f
        .data(&mut rd, "")
        .ok_or_else(|| e("the record has no data"))?
        .map_err(e)?;
    let attr = item.to_attribute().map_err(e)?;
    let mut v = attr.value(&mut rd).map_err(e)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0;
    loop {
        let n = v.read(&mut rd, &mut buf).map_err(e)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        total += n as u64;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    #[test]
    fn destination_must_be_another_disk() {
        assert!(super::check_destination(1, &[2]).is_ok());
        assert!(super::check_destination(1, &[1]).is_err());
        // A volume spanning disks that include the source, or an unknown one.
        assert!(super::check_destination(1, &[2, 1]).is_err());
        assert!(super::check_destination(1, &[]).is_err());
    }
}
