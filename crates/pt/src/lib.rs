//! Partition tables: GPT and MBR (with EBR chains), read with full CRC and
//! bounds validation, and written only through the safety guard's
//! `SafeWriter`.

pub mod gpt;
pub mod guid;
pub mod layout;
pub mod mbr;
pub mod table;

pub use guid::Guid;
pub use table::{Partition, PartitionKind, PartitionTable, TableError, read_table};
