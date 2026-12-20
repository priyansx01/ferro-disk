//! File systems, read-only.
//!
//! * [`boot`] — recognise NTFS, FAT12/16/32, exFAT, ReFS and BitLocker from
//!   a volume's first sector and read the basic numbers from it.
//! * [`inventory`] — turn a disk's raw bytes plus what Windows reports about
//!   its volumes into the [`ferrodisk_core::model::DiskInfo`] the app shows,
//!   including the safety flags the guard checks.

pub mod boot;
pub mod exec;
pub mod inventory;
pub mod relocate;
