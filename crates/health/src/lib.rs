//! Disk health (Phase 6). Everything here only reads.
//!
//! * [`smart`] — ATA SMART attributes and NVMe's health log, turned into a
//!   plain verdict with reasons.
//! * [`surface`] — reads every sector, maps the ones that can't be read,
//!   and stops at a time limit with what it found so far (L15).
//! * [`bench`] — sequential and random read speed.

pub mod bench;
pub mod smart;
pub mod surface;
