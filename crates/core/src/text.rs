//! Every sentence the app and the command line show about disks, in one
//! place for later translation. Refusal reasons live with the guard
//! ([`crate::guard::Refusal`]) and are listed here by reference.

pub const APP_NAME: &str = "Ferrodisk";

pub const NOTE_SYSTEM_DISK: &str =
    "Windows is running from this disk. Changes to it will run after a restart, outside Windows.";
pub const NOTE_BOOT_DISK: &str = "This PC starts from this disk.";
pub const NOTE_DYNAMIC: &str =
    "This is a dynamic disk. Ferrodisk can show it but doesn't change dynamic disks.";
pub const NOTE_STORAGE_SPACES: &str = "This disk belongs to Storage Spaces. Ferrodisk won't change it, and it can't be a target for moving Windows.";
pub const NOTE_RAID: &str =
    "This disk is behind a RAID controller or Intel VMD. Ferrodisk won't change it yet.";
pub const NOTE_USB_BRIDGE: &str =
    "This disk is connected over USB. It's fine for data, but Windows usually can't start from it.";
pub const NOTE_READ_ONLY: &str = "Windows reports this disk as read-only.";
pub const NOTE_OFFLINE: &str =
    "This disk is offline in Windows. Bring it online in Disk Management to use it.";
pub const NOTE_NOT_INITIALISED: &str = "This disk has no partition table yet.";

pub fn note_bitlocker_locked(what: &str) -> String {
    format!("{what} is encrypted with BitLocker and locked. Unlock it before changing this disk.")
}

pub fn note_hibernated(what: &str) -> String {
    format!(
        "{what} holds a hibernated or Fast Startup copy of Windows. Changing it now would corrupt data; shut that Windows down fully first."
    )
}

pub fn note_damaged_table(why: &str) -> String {
    format!("The partition table on this disk is damaged ({why}). Ferrodisk shows it read-only.")
}

pub fn note_table_repaired_from_backup(why: &str) -> String {
    format!("The main partition table is damaged ({why}); Ferrodisk is showing the backup copy.")
}

pub const READ_ONLY_BANNER: &str =
    "Read-only view. This version shows your disks but doesn't change anything.";

pub fn note_hibernation_unknown(what: &str) -> String {
    format!(
        "{what} has no drive letter or folder, so Ferrodisk can't check whether another Windows hibernated it. Give it a letter to resize or relabel it."
    )
}
