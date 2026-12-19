//! Disk and partition clone (Phase 4).
//!
//! * [`reader`] — reads a volume through the `std::io` traits, for the
//!   `ntfs` crate.
//! * [`used`] — which parts of a volume hold data: NTFS from `$Bitmap`,
//!   FAT32 from the FAT; anything else is copied whole.
//! * [`plan`] — the target disk's layout: same places, the last data
//!   partition grown into a larger disk, and new disk and partition IDs so
//!   Windows doesn't take one of two identical disks offline (L12).
//! * [`engine`] — copies the used ranges, hashes each chunk with BLAKE3,
//!   and reads the target back to check it before anything else happens
//!   (G5).

pub mod boot;
pub mod engine;
pub mod plan;
pub mod reader;
pub mod used;
