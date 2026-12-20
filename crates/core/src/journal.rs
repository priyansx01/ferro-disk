//! The on-disk journal that lets an interrupted operation resume (G6, L9).
//!
//! The journal is a small file with two state slots, written alternately,
//! each with a sequence number and a BLAKE3 hash. A write torn by a power
//! cut leaves the other slot, so the latest *complete* state is always
//! readable. A separate staging area holds one chunk of data that is about
//! to be overwritten in place (used by the copy engine in Phase 3), so it
//! can be rewritten after a crash.
//!
//! Default location: `%ProgramData%\Ferrodisk\journal\` on a volume the
//! operation doesn't touch (see README, "Defaults that can be changed").

use crate::plan::Op;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const MAGIC: &[u8; 8] = b"FDJRNL01";
pub const STAGE_MAGIC: &[u8; 8] = b"FDSTAGE1";
pub const SLOT_SIZE: u64 = 64 * 1024;
const HEADER: usize = 8 + 8 + 4 + 32;
/// Where the staging area starts in the file.
pub const STAGE_OFFSET: u64 = 2 * SLOT_SIZE;
const STAGE_HEADER: u64 = 4096;
/// Largest chunk the staging area holds.
pub const STAGE_MAX: u64 = 64 << 20;
/// Where the list of source-chunk hashes starts in the file.
pub const HASH_OFFSET: u64 = STAGE_OFFSET + STAGE_HEADER + STAGE_MAX;
pub const HASH_MAGIC: &[u8; 8] = b"FDHASH01";
/// At most this many chunk hashes (64 MiB of hashes).
pub const HASH_MAX: u64 = 2 << 20;

/// A byte store for the journal: a file, or memory in tests.
pub trait Store {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize>;
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<()>;
    fn sync(&mut self) -> io::Result<()>;
}

#[derive(Debug)]
pub struct FileStore(File);

impl FileStore {
    pub fn open(path: &Path) -> io::Result<FileStore> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Ok(FileStore(
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?,
        ))
    }
}

impl Store for FileStore {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.0.seek(SeekFrom::Start(offset))?;
        let mut n = 0;
        while n < buf.len() {
            match self.0.read(&mut buf[n..])? {
                0 => break,
                k => n += k,
            }
        }
        Ok(n)
    }
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<()> {
        self.0.seek(SeekFrom::Start(offset))?;
        self.0.write_all(buf)
    }
    fn sync(&mut self) -> io::Result<()> {
        self.0.sync_data()
    }
}

/// In-memory store that can tear its N-th write (keeping only half of it),
/// to test crash safety.
#[derive(Debug, Clone, Default)]
pub struct MemStore {
    pub data: Vec<u8>,
    pub tear_at: Option<u64>,
    pub writes: u64,
}

impl Store for MemStore {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let o = offset as usize;
        if o >= self.data.len() {
            return Ok(0);
        }
        let n = buf.len().min(self.data.len() - o);
        buf[..n].copy_from_slice(&self.data[o..o + n]);
        Ok(n)
    }
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<()> {
        let n = if self.tear_at == Some(self.writes) {
            buf.len() / 2
        } else {
            buf.len()
        };
        self.writes += 1;
        let o = offset as usize;
        if self.data.len() < o + n {
            self.data.resize(o + n, 0);
        }
        self.data[o..o + n].copy_from_slice(&buf[..n]);
        if n < buf.len() {
            return Err(io::Error::other("power cut (injected)"));
        }
        Ok(())
    }
    fn sync(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Where an in-place copy has got to (Phase 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyState {
    pub src: u64,
    pub dst: u64,
    pub len: u64,
    pub chunk: u64,
    /// Copy runs forward (dst < src) or backward (dst > src).
    pub forward: bool,
    /// Number of chunks.
    pub chunks: u64,
    /// The BLAKE3 of every source chunk is in the journal's hash area
    /// (see [`Journal::write_hashes`]).
    pub hashed: bool,
    /// Chunks finished and flushed.
    pub done: u64,
    /// Every destination chunk was read back and matched its hash.
    pub verified: bool,
    /// Steps after the copy (boot sector fix, final table) are done.
    pub finished: bool,
    /// The first bytes of the volume's boot sector (jump and OEM name),
    /// saved before they were blanked so that nothing mounts the volume at
    /// its old place during the move; written back at the new place.
    #[serde(default)]
    pub boot_head: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// Operation `op_index` has started; its effects may be partial.
    Running,
    /// Every operation finished.
    Finished,
    /// The user cancelled after operation `op_index` finished.
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub plan_id: String,
    pub disk: String,
    pub ops: Vec<Op>,
    pub op_index: usize,
    pub status: Status,
    pub copy: Option<CopyState>,
    /// The layout the queue was planned against, so an interrupted Apply
    /// can be resumed after a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<crate::plan::Layout>,
    /// The disk's table identity when Apply started, so the table can be
    /// rebuilt if a power cut left it unreadable (a torn EBR chain).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_ids: Option<TableIds>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableIds {
    pub mbr_signature: Option<u32>,
    pub mbr_boot_code: Option<Vec<u8>>,
    pub gpt_disk_guid: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    #[error("journal I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("the journal state is too large ({0} bytes)")]
    TooLarge(usize),
}

#[derive(Debug)]
pub struct Journal<S: Store> {
    store: S,
    seq: u64,
    latest_slot: Option<usize>,
}

fn read_slot<S: Store>(store: &mut S, slot: usize) -> Option<(u64, Vec<u8>)> {
    let mut buf = vec![0u8; SLOT_SIZE as usize];
    let n = store.read_at(slot as u64 * SLOT_SIZE, &mut buf).ok()?;
    if n < HEADER || &buf[..8] != MAGIC {
        return None;
    }
    let seq = u64::from_le_bytes(buf[8..16].try_into().ok()?);
    let len = u32::from_le_bytes(buf[16..20].try_into().ok()?) as usize;
    if HEADER + len > n {
        return None;
    }
    let payload = &buf[HEADER..HEADER + len];
    if blake3::hash(payload).as_bytes() != &buf[20..52] {
        return None;
    }
    Some((seq, payload.to_vec()))
}

impl<S: Store> Journal<S> {
    /// Opens a journal, finding the newest complete state if there is one.
    pub fn open(mut store: S) -> Journal<S> {
        let a = read_slot(&mut store, 0);
        let b = read_slot(&mut store, 1);
        let (seq, latest_slot) = match (&a, &b) {
            (Some((sa, _)), Some((sb, _))) if sb > sa => (*sb, Some(1)),
            (Some((sa, _)), _) => (*sa, Some(0)),
            (None, Some((sb, _))) => (*sb, Some(1)),
            (None, None) => (0, None),
        };
        Journal {
            store,
            seq,
            latest_slot,
        }
    }

    /// The newest complete state.
    pub fn latest(&mut self) -> Option<State> {
        let slot = self.latest_slot?;
        let (_, payload) = read_slot(&mut self.store, slot)?;
        serde_json::from_slice(&payload).ok()
    }

    /// Writes `state` to the slot that doesn't hold the newest state, and
    /// syncs, so the previous state survives a torn write.
    pub fn record(&mut self, state: &State) -> Result<(), JournalError> {
        let payload = serde_json::to_vec(state).map_err(io::Error::other)?;
        if HEADER + payload.len() > SLOT_SIZE as usize {
            return Err(JournalError::TooLarge(payload.len()));
        }
        let seq = self.seq + 1;
        let slot = match self.latest_slot {
            Some(0) => 1,
            _ => 0,
        };
        let mut buf = Vec::with_capacity(HEADER + payload.len());
        buf.extend_from_slice(MAGIC);
        buf.extend_from_slice(&seq.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(blake3::hash(&payload).as_bytes());
        buf.extend_from_slice(&payload);
        self.store.write_at(slot as u64 * SLOT_SIZE, &buf)?;
        self.store.sync()?;
        self.seq = seq;
        self.latest_slot = Some(slot);
        Ok(())
    }

    /// Saves one chunk that is about to be overwritten in place.
    pub fn stage(&mut self, index: u64, data: &[u8]) -> Result<(), JournalError> {
        self.store.write_at(STAGE_OFFSET + STAGE_HEADER, data)?;
        self.store.sync()?;
        let mut h = vec![0u8; 8 + 8 + 8 + 32];
        h[..8].copy_from_slice(STAGE_MAGIC);
        h[8..16].copy_from_slice(&index.to_le_bytes());
        h[16..24].copy_from_slice(&(data.len() as u64).to_le_bytes());
        h[24..56].copy_from_slice(blake3::hash(data).as_bytes());
        self.store.write_at(STAGE_OFFSET, &h)?;
        self.store.sync()?;
        Ok(())
    }

    /// The staged chunk, if one is there and its hash checks out.
    pub fn staged(&mut self) -> Option<(u64, Vec<u8>)> {
        let mut h = [0u8; 56];
        if self.store.read_at(STAGE_OFFSET, &mut h).ok()? < 56 || &h[..8] != STAGE_MAGIC {
            return None;
        }
        let index = u64::from_le_bytes(h[8..16].try_into().ok()?);
        let len = u64::from_le_bytes(h[16..24].try_into().ok()?) as usize;
        if len as u64 > STAGE_MAX {
            return None;
        }
        let mut data = vec![0u8; len];
        if self.store.read_at(STAGE_OFFSET + STAGE_HEADER, &mut data).ok()? < len {
            return None;
        }
        (blake3::hash(&data).as_bytes() == &h[24..56]).then_some((index, data))
    }

    /// Forgets the staged chunk.
    pub fn clear_stage(&mut self) -> Result<(), JournalError> {
        self.store.write_at(STAGE_OFFSET, &[0u8; 56])?;
        self.store.sync()?;
        Ok(())
    }

    /// Saves the BLAKE3 hash of every source chunk, before any of them is
    /// overwritten, so the copy can be checked even after a restart.
    pub fn write_hashes(&mut self, hashes: &[[u8; 32]]) -> Result<(), JournalError> {
        if hashes.len() as u64 > HASH_MAX {
            return Err(JournalError::TooLarge(hashes.len() * 32));
        }
        let body: Vec<u8> = hashes.iter().flatten().copied().collect();
        self.store.write_at(HASH_OFFSET + 4096, &body)?;
        self.store.sync()?;
        let mut h = vec![0u8; 8 + 8 + 32];
        h[..8].copy_from_slice(HASH_MAGIC);
        h[8..16].copy_from_slice(&(hashes.len() as u64).to_le_bytes());
        h[16..48].copy_from_slice(blake3::hash(&body).as_bytes());
        self.store.write_at(HASH_OFFSET, &h)?;
        self.store.sync()?;
        Ok(())
    }

    /// The saved chunk hashes, if they are there and intact.
    pub fn hashes(&mut self) -> Option<Vec<[u8; 32]>> {
        let mut h = [0u8; 48];
        if self.store.read_at(HASH_OFFSET, &mut h).ok()? < 48 || &h[..8] != HASH_MAGIC {
            return None;
        }
        let n = u64::from_le_bytes(h[8..16].try_into().ok()?);
        if n > HASH_MAX {
            return None;
        }
        let mut body = vec![0u8; n as usize * 32];
        if self.store.read_at(HASH_OFFSET + 4096, &mut body).ok()? < body.len() {
            return None;
        }
        if blake3::hash(&body).as_bytes() != &h[16..48] {
            return None;
        }
        Some(body.as_chunks::<32>().0.to_vec())
    }

    /// Forgets the saved hashes.
    pub fn clear_hashes(&mut self) -> Result<(), JournalError> {
        self.store.write_at(HASH_OFFSET, &[0u8; 48])?;
        self.store.sync()?;
        Ok(())
    }

    pub fn into_store(self) -> S {
        self.store
    }
}

impl<S: Store + ?Sized> Store for &mut S {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        (**self).read_at(offset, buf)
    }
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<()> {
        (**self).write_at(offset, buf)
    }
    fn sync(&mut self) -> io::Result<()> {
        (**self).sync()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(i: usize) -> State {
        State {
            plan_id: "p".into(),
            disk: "d".into(),
            ops: vec![],
            op_index: i,
            status: Status::Running,
            copy: None,
            base: None,
            table_ids: None,
        }
    }

    #[test]
    fn hashes_roundtrip_and_torn() {
        let mut j = Journal::open(MemStore::default());
        assert!(j.hashes().is_none());
        let hs: Vec<[u8; 32]> = (0..1000u32)
            .map(|i| *blake3::hash(&i.to_le_bytes()).as_bytes())
            .collect();
        j.write_hashes(&hs).unwrap();
        assert_eq!(j.hashes().unwrap(), hs);
        let mut store = j.into_store();
        // A torn rewrite of the list keeps the header from matching.
        store.tear_at = Some(store.writes);
        let mut j = Journal::open(&mut store);
        let other: Vec<[u8; 32]> = hs.iter().rev().copied().collect();
        assert!(j.write_hashes(&other).is_err());
        assert!(j.hashes().is_none(), "a torn list must not read as valid");
    }

    #[test]
    fn journal_roundtrip_and_alternation() {
        let mut j = Journal::open(MemStore::default());
        assert!(j.latest().is_none());
        for i in 0..5 {
            j.record(&state(i)).unwrap();
            assert_eq!(j.latest().unwrap().op_index, i);
        }
        let mut j = Journal::open(j.into_store());
        assert_eq!(j.latest().unwrap().op_index, 4);
    }

    #[test]
    fn torn_journal_write_recovers() {
        // Tear the first, second, ... write after three good records.
        for extra in 0..3u64 {
            let mut store = MemStore::default();
            {
                let mut j = Journal::open(&mut store);
                for i in 0..3 {
                    j.record(&state(i)).unwrap();
                }
            }
            let mut j = Journal::open(&mut store);
            for k in 0..extra {
                j.record(&state(3 + k as usize)).unwrap();
            }
            let good = 2 + extra as usize;
            store.tear_at = Some(store.writes);
            let mut j = Journal::open(&mut store);
            let r = j.record(&state(100));
            assert!(r.is_err());
            let mut j = Journal::open(&mut store);
            assert_eq!(
                j.latest().unwrap().op_index,
                good,
                "torn write must leave the previous state"
            );
            store.tear_at = None;
        }
    }

    #[test]
    fn garbage_is_not_a_state() {
        let mut j = Journal::open(MemStore {
            data: vec![0xAB; 3 * SLOT_SIZE as usize],
            ..Default::default()
        });
        assert!(j.latest().is_none());
        assert!(j.staged().is_none());
    }

    #[test]
    fn stage_roundtrip_and_torn_stage() {
        let mut j = Journal::open(MemStore::default());
        let data = vec![7u8; 1 << 20];
        j.stage(42, &data).unwrap();
        assert_eq!(j.staged(), Some((42, data.clone())));
        j.clear_stage().unwrap();
        assert!(j.staged().is_none());
        // Torn data write: the header was never written, nothing is staged.
        let mut store = j.into_store();
        store.tear_at = Some(store.writes);
        let mut j = Journal::open(store);
        assert!(j.stage(43, &data).is_err());
        assert!(j.staged().is_none());
    }

    #[test]
    fn file_store_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("j").join("x.fdj");
        let mut j = Journal::open(FileStore::open(&p).unwrap());
        j.record(&state(9)).unwrap();
        let mut j = Journal::open(FileStore::open(&p).unwrap());
        assert_eq!(j.latest().unwrap().op_index, 9);
    }
}
