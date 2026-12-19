//! Platform-free heart of Ferrodisk.
//!
//! * [`io`] — the block-device traits every back end implements, plus an
//!   in-memory disk for tests and simulation.
//! * [`guard`] — the safety guard. [`guard::SafeWriter`] is the only way to
//!   write a sector, and it needs a [`guard::WriteToken`] from
//!   [`guard::Guard`].
//! * [`manifest`] — BLAKE3 hash manifests per file and per 1 MiB block, used
//!   to prove that an operation kept every byte.
//! * [`units`] — byte sizes, alignment and parsing of sizes like `500GiB`.

pub mod compose;
pub mod deps;
pub mod fault;
pub mod guard;
pub mod identity;
pub mod io;
pub mod journal;
pub mod manifest;
pub mod model;
pub mod mover;
pub mod plan;
pub mod progress;
pub mod queue;
pub mod text;
pub mod timebox;
pub mod units;

pub use guard::{Guard, Mode, Refusal, SafeWriter, WriteToken};
pub use identity::{DiskFlags, DiskIdentity, DiskKind};
pub use io::{BlockDevice, BlockWrite, MemDisk};
