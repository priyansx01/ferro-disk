//! What makes a cloned Windows start from its new disk (L5, L11, L12).
//!
//! * **MountedDevices.** Windows finds its own C: through the registry
//!   value `\DosDevices\C:` in `HKLM\SYSTEM\MountedDevices`. On a GPT disk
//!   it holds `DMIO:ID:` and the partition's GUID; on an MBR disk the disk
//!   signature and the partition's byte offset. The clone gets new GUIDs (so
//!   both disks can be attached at once), so the clone's own SYSTEM hive must
//!   name the new ones, or Windows on the clone gives its system volume
//!   another letter and fails to start.
//! * **Boot files.** `bcdboot` copies the boot manager to the clone's EFI
//!   system partition (or active partition on BIOS) and writes a BCD store
//!   that points at the clone's Windows.
//! * **Boot order.** A one-time `{fwbootmgr}` boot sequence starts the new
//!   disk next time, so the user doesn't have to change the firmware by hand.
//!
//! This module builds the values and commands; the Windows back end runs
//! them.

use ferrodisk_pt::guid::Guid;

/// The `MountedDevices` value naming a GPT partition.
pub fn gpt_mount_value(partition: &Guid) -> Vec<u8> {
    let mut v = b"DMIO:ID:".to_vec();
    v.extend_from_slice(&partition.0);
    v
}

/// The `MountedDevices` value naming an MBR partition.
pub fn mbr_mount_value(disk_signature: u32, offset: u64) -> Vec<u8> {
    let mut v = disk_signature.to_le_bytes().to_vec();
    v.extend_from_slice(&offset.to_le_bytes());
    v
}

/// The firmware a clone should boot with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Firmware {
    Uefi,
    Bios,
}

/// Arguments for `bcdboot`: copy boot files from `windows_dir` (such as
/// `T:\Windows` on the clone) to the boot partition mounted at
/// `boot_letter`. `/f` picks the firmware's file set only; `bcdboot` is not
/// told to change this PC's own firmware entries (`/bcdclean` and `/addlast`
/// aren't used, and the boot order is set separately).
pub fn bcdboot_args(windows_dir: &str, boot_letter: char, fw: Firmware) -> Vec<String> {
    vec![
        windows_dir.to_string(),
        "/s".into(),
        format!("{boot_letter}:"),
        "/f".into(),
        match fw {
            Firmware::Uefi => "UEFI".into(),
            Firmware::Bios => "BIOS".into(),
        },
    ]
}

/// Arguments for `bcdedit` to start firmware entry `entry` once, at the
/// next restart only (the usual order comes back after it).
pub fn boot_next_args(entry: &str) -> Vec<String> {
    vec![
        "/set".into(),
        "{fwbootmgr}".into(),
        "bootsequence".into(),
        entry.into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_values_have_windows_layout() {
        let g: Guid = "0a1b2c3d-4e5f-4061-8723-456789abcdef".parse().unwrap();
        let v = gpt_mount_value(&g);
        assert_eq!(&v[..8], b"DMIO:ID:");
        // GUID in Windows' in-memory order: first three fields little-endian.
        assert_eq!(&v[8..12], &[0x3d, 0x2c, 0x1b, 0x0a]);
        assert_eq!(v.len(), 24);
        let m = mbr_mount_value(0x1234_5678, 1_048_576);
        assert_eq!(m, vec![0x78, 0x56, 0x34, 0x12, 0, 0, 0x10, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn bcdboot_never_asks_to_rewrite_this_pcs_firmware() {
        let a = bcdboot_args(r"T:\Windows", 'S', Firmware::Uefi);
        assert_eq!(a, [r"T:\Windows", "/s", "S:", "/f", "UEFI"]);
        assert!(
            !a.iter()
                .any(|x| x.eq_ignore_ascii_case("/bcdclean") || x.eq_ignore_ascii_case("/addlast"))
        );
        assert_eq!(
            boot_next_args("{abc}"),
            ["/set", "{fwbootmgr}", "bootsequence", "{abc}"]
        );
    }
}
