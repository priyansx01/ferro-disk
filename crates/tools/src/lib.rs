//! "Free up space" tools (Phase 8). They read files and folders; the only
//! thing that deletes is the junk cleaner, and only what the user ticked
//! in its preview.
//!
//! * [`space`] — folder sizes, the largest files, and a treemap layout.
//! * [`dupes`] — files with the same content (size, then BLAKE3).
//! * [`junk`] — temporary files, shown first and deleted only on request.

pub mod dupes;
pub mod junk;
pub mod space;
