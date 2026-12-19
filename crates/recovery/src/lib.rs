//! Recovery (Phase 7). Scanning only reads the disk; recovered files are
//! written somewhere else (never to the disk being recovered), and a found
//! partition is put back through the normal planner, queue and guard.
//!
//! * [`scan`] — lost partitions, from boot sectors and NTFS backup boot
//!   sectors.
//! * [`undelete`] — deleted files on NTFS, from MFT records no longer in
//!   use.
//! * [`carve`] — JPEG, PNG and PDF files found by their signatures, for
//!   when nothing else is left.

pub mod carve;
pub mod scan;
pub mod undelete;
