//! Reads a drive's own health data: the NVMe SMART / Health log through
//! the storage protocol query, or ATA SMART attributes through
//! SMART_RCV_DRIVE_DATA. Virtual disks and many USB bridges answer
//! neither; that comes back as `Ok(None)`, shown as "not available".

use crate::Result;
use crate::ioctl;
use crate::raw::open_handle;
use ferrodisk_health::smart::{Health, ata_attributes, ata_health, nvme_health};
use windows::Win32::System::Ioctl::{IOCTL_STORAGE_QUERY_PROPERTY, SMART_RCV_DRIVE_DATA};

fn nvme_log(path: &str) -> Result<Option<Vec<u8>>> {
    let h = open_handle(path, false)?;
    // STORAGE_PROPERTY_QUERY { PropertyId = StorageDeviceProtocolSpecificProperty
    // (50), QueryType = PropertyStandardQuery (0) } followed, in its
    // AdditionalParameters, by STORAGE_PROTOCOL_SPECIFIC_DATA (40 bytes):
    // ProtocolType = ProtocolTypeNvme (3), DataType = NVMeDataTypeLogPage
    // (2), request value 2 (SMART / Health log), data offset 40, length
    // 512. The reply is STORAGE_PROTOCOL_DATA_DESCRIPTOR (8 bytes, then the
    // same 40-byte block) with the log at the offset it names.
    let mut buf = vec![0u8; 8 + 40 + 512];
    let put = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    put(&mut buf, 0, 50);
    put(&mut buf, 4, 0);
    put(&mut buf, 8, 3);
    put(&mut buf, 12, 2);
    put(&mut buf, 16, 2);
    put(&mut buf, 20, 0);
    put(&mut buf, 24, 40);
    put(&mut buf, 28, 512);
    let input = buf.clone();
    match ioctl::call(
        h.raw(),
        IOCTL_STORAGE_QUERY_PROPERTY,
        "IOCTL_STORAGE_QUERY_PROPERTY(NVMe log)",
        &input,
        &mut buf,
    ) {
        Ok(n) if n >= 8 + 40 => {
            let off = u32::from_le_bytes(buf[8 + 16..8 + 20].try_into().expect("4")) as usize;
            let len = u32::from_le_bytes(buf[8 + 20..8 + 24].try_into().expect("4")) as usize;
            let start = 8 + off;
            if len >= 512 && start + 512 <= buf.len() {
                Ok(Some(buf[start..start + 512].to_vec()))
            } else {
                Ok(None)
            }
        }
        _ => Ok(None),
    }
}

fn ata_read(path: &str, feature: u8) -> Result<Option<Vec<u8>>> {
    let h = open_handle(path, true)?;
    // SENDCMDINPARAMS (packed, 33 bytes): cBufferSize = 512, IDEREGS for
    // SMART (features = READ ATTRIBUTES 0xD0 or READ THRESHOLDS 0xD1,
    // count 1, number 1, cylinder 0xC24F, drive/head 0xA0, command 0xB0).
    // The reply is SENDCMDOUTPARAMS: 16 bytes of status, then 512 bytes.
    let mut input = vec![0u8; 33];
    input[0..4].copy_from_slice(&512u32.to_le_bytes());
    input[4..12].copy_from_slice(&[feature, 1, 1, 0x4F, 0xC2, 0xA0, 0xB0, 0]);
    let mut out = vec![0u8; 16 + 512];
    match ioctl::call(
        h.raw(),
        SMART_RCV_DRIVE_DATA,
        "SMART_RCV_DRIVE_DATA",
        &input,
        &mut out,
    ) {
        Ok(n) if n >= 16 + 362 => Ok(Some(out[16..].to_vec())),
        _ => Ok(None),
    }
}

/// The drive's health as it reports it, or `None` when it doesn't (virtual
/// disks, many USB bridges).
pub fn health(path: &str) -> Result<Option<Health>> {
    if let Some(log) = nvme_log(path)? {
        return Ok(Some(nvme_health(&log)));
    }
    // A disk that refuses the ATA command just doesn't speak SMART.
    match (ata_read(path, 0xD0), ata_read(path, 0xD1)) {
        (Ok(Some(d)), Ok(Some(t))) => Ok(Some(ata_health(&ata_attributes(&d, &t)))),
        _ => Ok(None),
    }
}
