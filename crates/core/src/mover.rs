//! The journalled copy engine for in-place moves (G4, G5, L9).
//!
//! It moves `len` bytes from `src` to `dst` on the same disk, where the
//! two ranges may overlap. Chunks are copied in the order that never
//! overwrites source data that hasn't been copied yet: front to back when
//! moving towards the start of the disk, back to front when moving towards
//! the end.
//!
//! What makes it safe to cut the power at any point:
//!
//! 1. Before anything is written, the BLAKE3 hash of every source chunk is
//!    saved in the journal.
//! 2. When a chunk's destination overlaps its own source (the move is
//!    shorter than a chunk), the chunk is first saved to the journal's
//!    staging area, so a torn write can be redone from there.
//! 3. After each chunk is written and flushed, the journal records it as
//!    done. A chunk that was being written when the power went is simply
//!    written again, from the source or from staging.
//! 4. Every chunk read is checked against its saved hash before it is
//!    written, and every destination chunk is read back and checked at the
//!    end. Only then may the caller point the partition table at the new
//!    place (releasing the old data).

use crate::guard::{SafeWriter, WriteError};
use crate::io::{BlockWrite, IoError};
use crate::journal::{CopyState, Journal, JournalError, STAGE_MAX, State, Store};
use crate::progress::Progress;
use crate::units::MIB;
use std::sync::Mutex;

/// Default chunk size.
pub const CHUNK: u64 = 16 * MIB;

#[derive(Debug, thiserror::Error)]
pub enum MoveError {
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Io(#[from] IoError),
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error(
        "The data at chunk {chunk} no longer matches what was there when the move started, so \
         Ferrodisk stopped before writing it. Nothing past chunk {chunk} was changed."
    )]
    SourceChanged { chunk: u64 },
    #[error(
        "After the move, chunk {chunk} read back differently from the original. The partition \
         table still points at the old place; don't use this disk until it is checked."
    )]
    VerifyFailed { chunk: u64 },
    #[error("The journal's list of chunk hashes is missing or damaged, so the move can't be resumed safely.")]
    HashesLost,
    #[error("The journal describes a different move ({0}).")]
    Mismatch(&'static str),
    #[error("The move was stopped before chunk {chunk}; it can be resumed.")]
    Stopped { chunk: u64 },
    #[error("The move range isn't sector-aligned.")]
    Unaligned,
}

/// A new copy plan.
pub fn new_copy(src: u64, dst: u64, len: u64, chunk: u64) -> CopyState {
    let chunk = chunk.clamp(1, STAGE_MAX);
    CopyState {
        src,
        dst,
        len,
        chunk,
        forward: dst < src,
        chunks: len.div_ceil(chunk),
        hashed: false,
        done: 0,
        verified: false,
        finished: false,
        boot_head: None,
    }
}

/// Byte offset inside the range and length of chunk `k` in copy order.
fn chunk_at(c: &CopyState, k: u64) -> (u64, u64) {
    let full = c.len / c.chunk;
    let tail = c.len % c.chunk;
    if c.forward {
        let off = k * c.chunk;
        (off, (c.len - off).min(c.chunk))
    } else {
        // Back to front: chunk 0 is the last full chunk; the short piece at
        // the very start goes last.
        if k < full {
            let off = c.len - (k + 1) * c.chunk;
            (off, c.chunk)
        } else {
            (0, tail)
        }
    }
}

/// Whether a chunk's destination overlaps its own source.
fn self_overlap(c: &CopyState) -> bool {
    c.src.abs_diff(c.dst) < c.chunk
}

/// What the move calls between chunks; return `false` to stop (tests use
/// it to cut the move short; the app uses it for pausing).
pub type Gate<'a> = &'a mut dyn FnMut(u64) -> bool;

/// Runs (or resumes) the copy described by `state.copy`, recording each
/// step in `journal`. Returns when every chunk is copied and verified.
pub fn run<D: BlockWrite, S: Store>(
    w: &mut SafeWriter<D>,
    journal: &mut Journal<S>,
    state: &mut State,
    progress: &Mutex<Progress>,
    gate: Gate,
) -> Result<(), MoveError> {
    let mut c = state.copy.clone().expect("a copy state");
    let sector = w.device().logical_sector_size() as u64;
    if !(c.src.is_multiple_of(sector)
        && c.dst.is_multiple_of(sector)
        && c.len.is_multiple_of(sector)
        && c.chunk.is_multiple_of(sector))
    {
        return Err(MoveError::Unaligned);
    }
    if c.verified {
        return Ok(());
    }
    let mut buf = vec![0u8; c.chunk as usize];

    // 1. Hash the source, before anything is overwritten.
    let hashes = if c.hashed {
        let h = journal.hashes().ok_or(MoveError::HashesLost)?;
        if h.len() as u64 != c.chunks {
            return Err(MoveError::Mismatch("chunk count"));
        }
        h
    } else {
        set_phase(progress, 0, c.len);
        let mut h = Vec::with_capacity(c.chunks as usize);
        for k in 0..c.chunks {
            let (off, n) = chunk_at(&c, k);
            let b = &mut buf[..n as usize];
            w.read_at(c.src + off, b)?;
            h.push(*blake3::hash(b).as_bytes());
            advance(progress, n);
        }
        journal.write_hashes(&h)?;
        c.hashed = true;
        state.copy = Some(c.clone());
        journal.record(state)?;
        h
    };

    // 2. Copy, chunk by chunk.
    let stage = self_overlap(&c);
    set_phase(progress, 1, c.len);
    let mut moved: u64 = (0..c.done).map(|k| chunk_at(&c, k).1).sum();
    if let Ok(mut p) = progress.lock() {
        p.set_done(moved);
    }
    while c.done < c.chunks {
        let k = c.done;
        if !gate(k) {
            return Err(MoveError::Stopped { chunk: k });
        }
        let (off, n) = chunk_at(&c, k);
        let b = &mut buf[..n as usize];
        w.read_at(c.src + off, b)?;
        if blake3::hash(b).as_bytes() != &hashes[k as usize] {
            // The source of this chunk was partly overwritten by a write
            // that a power cut interrupted; the staged copy has it.
            match journal.staged() {
                Some((i, data)) if i == k && blake3::hash(&data).as_bytes() == &hashes[k as usize] => {
                    b.copy_from_slice(&data);
                }
                _ => return Err(MoveError::SourceChanged { chunk: k }),
            }
        } else if stage {
            journal.stage(k, b)?;
        }
        w.write_at(c.dst + off, b)?;
        w.flush()?;
        c.done = k + 1;
        state.copy = Some(c.clone());
        journal.record(state)?;
        moved += n;
        if let Ok(mut p) = progress.lock() {
            p.set_done(moved);
        }
    }

    // 3. Read every destination chunk back.
    set_phase(progress, 2, c.len);
    for k in 0..c.chunks {
        let (off, n) = chunk_at(&c, k);
        let b = &mut buf[..n as usize];
        w.read_at(c.dst + off, b)?;
        if blake3::hash(b).as_bytes() != &hashes[k as usize] {
            return Err(MoveError::VerifyFailed { chunk: k });
        }
        advance(progress, n);
    }
    c.verified = true;
    state.copy = Some(c);
    journal.record(state)?;
    journal.clear_stage()?;
    Ok(())
}

fn set_phase(progress: &Mutex<Progress>, offset: usize, total: u64) {
    if let Ok(mut p) = progress.lock() {
        p.start_phase(PHASE_BASE + offset, total);
    }
}

fn advance(progress: &Mutex<Progress>, n: u64) {
    if let Ok(mut p) = progress.lock() {
        p.advance(n);
    }
}

/// Index of the "Checking the data to move" phase in a progress object
/// made by [`progress_phases`]; "Moving" and "Verifying" follow it.
pub const PHASE_BASE: usize = 2;

/// The phases an Apply reports, in order. Indexes 0 and 1 are used by the
/// executor ("Applying", "Wiping").
pub fn progress_phases() -> Vec<crate::progress::Phase> {
    [
        ("Applying changes", 1.0),
        ("Wiping", 1.0),
        ("Checking the data to move", 1.0),
        ("Moving data", 4.0),
        ("Verifying the moved data", 1.0),
    ]
    .into_iter()
    .map(|(name, weight)| crate::progress::Phase {
        name: name.into(),
        weight,
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fault::FaultyDisk;
    use crate::guard::{Extent, Guard, Mode};
    use crate::identity::DiskIdentity;
    use crate::io::MemDisk;
    use crate::journal::{MemStore, Status};
    use crate::manifest::TestRng;
    use proptest::prelude::*;

    const SS: u64 = 512;

    fn disk(len: u64, seed: u64) -> MemDisk {
        let mut data = vec![0u8; len as usize];
        TestRng::new(seed).fill(&mut data);
        MemDisk::from_bytes(data, SS as u32)
    }

    fn writer<D: BlockWrite>(mut d: D) -> SafeWriter<D> {
        let id = DiskIdentity::memory(&mut d).unwrap();
        let t = Guard::new(Mode::Normal)
            .authorize(&id, &[Extent::new(0, d.len())], "plan")
            .unwrap();
        SafeWriter::open(d, t, &id).unwrap()
    }

    fn state(c: CopyState) -> State {
        State {
            plan_id: "plan".into(),
            disk: "mem".into(),
            ops: vec![],
            op_index: 0,
            status: Status::Running,
            copy: Some(c),
            base: None,
            table_ids: None,
        }
    }

    fn progress() -> Mutex<Progress> {
        Mutex::new(Progress::new(progress_phases()))
    }

    /// Moves on a copy of `orig` with `faults` injected power cuts, then
    /// resumes until done, and checks the result.
    fn check_move(orig: &MemDisk, src: u64, dst: u64, len: u64, chunk: u64, cuts: &[(u64, bool)]) {
        let mut d = orig.clone();
        let mut store = MemStore::default();
        let mut cuts = cuts.iter();
        loop {
            let mut j = Journal::open(&mut store);
            let mut s = j
                .latest()
                .unwrap_or_else(|| state(new_copy(src, dst, len, chunk)));
            let result;
            (d, result) = match cuts.next() {
                Some(&(after, tear)) => {
                    let mut w = writer(FaultyDisk::new(d, after, tear));
                    let r = run(&mut w, &mut j, &mut s, &progress(), &mut |_| true);
                    // The device may be "gone"; take the bytes as they are.
                    (w.device().clone().into_inner(), r)
                }
                None => {
                    let mut w = writer(d);
                    let r = run(&mut w, &mut j, &mut s, &progress(), &mut |_| true);
                    (w.finish().unwrap(), r)
                }
            };
            match result {
                Ok(()) => break,
                Err(MoveError::Write(_) | MoveError::Io(_) | MoveError::Journal(_)) => continue,
                Err(e) => panic!("move failed: {e}"),
            }
        }
        let got = &d.bytes()[dst as usize..(dst + len) as usize];
        let want = &orig.bytes()[src as usize..(src + len) as usize];
        assert!(got == want, "moved data differs ({src} -> {dst}, {len} bytes)");
        // Nothing outside the source and destination changed.
        let lo = src.min(dst) as usize;
        let hi = (src.max(dst) + len) as usize;
        assert_eq!(&d.bytes()[..lo], &orig.bytes()[..lo]);
        assert_eq!(&d.bytes()[hi..], &orig.bytes()[hi..]);
    }

    #[test]
    fn moves_left_right_and_overlapping() {
        let orig = disk(8 * MIB, 1);
        for (src, dst, len) in [
            (2 * MIB, MIB, 3 * MIB),
            (MIB, 2 * MIB, 3 * MIB),
            (MIB, MIB + 512, 3 * MIB),
            (4 * MIB, 4 * MIB - 512, 3 * MIB + 1024),
            (0, 5 * MIB, 3 * MIB),
        ] {
            check_move(&orig, src, dst, len, 256 * 1024, &[]);
        }
    }

    #[test]
    fn same_place_is_a_no_op_copy() {
        let orig = disk(4 * MIB, 2);
        check_move(&orig, MIB, MIB, MIB, 64 * 1024, &[]);
    }

    #[test]
    fn stopped_move_resumes() {
        let orig = disk(8 * MIB, 3);
        let mut d = orig.clone();
        let mut store = MemStore::default();
        let mut s = state(new_copy(MIB, 2 * MIB + 512, 4 * MIB, 128 * 1024));
        {
            let mut j = Journal::open(&mut store);
            let mut w = writer(d);
            let r = run(&mut w, &mut j, &mut s, &progress(), &mut |k| k < 10);
            assert!(matches!(r, Err(MoveError::Stopped { chunk: 10 })));
            d = w.finish().unwrap();
        }
        let mut j = Journal::open(&mut store);
        let mut s = j.latest().unwrap();
        assert_eq!(s.copy.as_ref().unwrap().done, 10);
        let mut w = writer(d);
        run(&mut w, &mut j, &mut s, &progress(), &mut |_| true).unwrap();
        let d = w.finish().unwrap();
        assert!(s.copy.unwrap().verified);
        assert_eq!(
            &d.bytes()[(2 * MIB + 512) as usize..(6 * MIB + 512) as usize],
            &orig.bytes()[MIB as usize..(5 * MIB) as usize]
        );
    }

    #[test]
    fn changed_source_is_refused_before_writing() {
        let orig = disk(8 * MIB, 4);
        let mut store = MemStore::default();
        let mut s = state(new_copy(4 * MIB, MIB, 2 * MIB, 256 * 1024));
        let mut j = Journal::open(&mut store);
        let mut d = orig.clone();
        {
            let mut w = writer(d);
            let _ = run(&mut w, &mut j, &mut s, &progress(), &mut |k| k < 2);
            d = w.finish().unwrap();
        }
        // Something else writes into the part not yet copied.
        d.poke(5 * MIB, &[0xEE; 512]);
        let mut s = j.latest().unwrap();
        let mut w = writer(d);
        let r = run(&mut w, &mut j, &mut s, &progress(), &mut |_| true);
        assert!(matches!(r, Err(MoveError::SourceChanged { .. })), "{r:?}");
    }

    #[test]
    fn lost_hashes_stop_a_resume() {
        let orig = disk(4 * MIB, 5);
        let mut store = MemStore::default();
        let mut s = state(new_copy(2 * MIB, MIB, MIB, 64 * 1024));
        {
            let mut j = Journal::open(&mut store);
            let mut w = writer(orig.clone());
            let _ = run(&mut w, &mut j, &mut s, &progress(), &mut |k| k < 3);
            j.clear_hashes().unwrap();
        }
        let mut j = Journal::open(&mut store);
        let mut s = j.latest().unwrap();
        let mut w = writer(orig);
        assert!(matches!(
            run(&mut w, &mut j, &mut s, &progress(), &mut |_| true),
            Err(MoveError::HashesLost)
        ));
    }

    /// A device that silently stores one byte wrong on its N-th write, like
    /// a failing drive or a buggy driver.
    #[derive(Debug, Clone)]
    struct LyingDisk {
        inner: MemDisk,
        bad_write: u64,
        writes: u64,
    }
    impl crate::io::BlockDevice for LyingDisk {
        fn len(&self) -> u64 {
            self.inner.len()
        }
        fn logical_sector_size(&self) -> u32 {
            self.inner.logical_sector_size()
        }
        fn read_at(&mut self, o: u64, b: &mut [u8]) -> Result<(), IoError> {
            self.inner.read_at(o, b)
        }
    }
    impl BlockWrite for LyingDisk {
        fn write_at(&mut self, p: &crate::io::WriteProof, o: u64, b: &[u8]) -> Result<(), IoError> {
            let mut v = b.to_vec();
            if self.writes == self.bad_write {
                v[7] ^= 0x40;
            }
            self.writes += 1;
            self.inner.write_at(p, o, &v)
        }
        fn flush(&mut self, p: &crate::io::WriteProof) -> Result<(), IoError> {
            self.inner.flush(p)
        }
    }

    #[test]
    fn corrupt_write_is_caught_by_verify() {
        let orig = disk(8 * MIB, 7);
        let lying = LyingDisk {
            inner: orig,
            bad_write: 2,
            writes: 0,
        };
        let mut j = Journal::open(MemStore::default());
        let mut s = state(new_copy(5 * MIB, MIB, 2 * MIB, 256 * 1024));
        let mut w = writer(lying);
        let r = run(&mut w, &mut j, &mut s, &progress(), &mut |_| true);
        assert!(matches!(r, Err(MoveError::VerifyFailed { chunk: 2 })), "{r:?}");
        assert!(!j.latest().unwrap().copy.unwrap().verified);
    }

    #[test]
    fn progress_reaches_100_and_never_drops() {
        let orig = disk(4 * MIB, 6);
        let p = progress();
        let mut j = Journal::open(MemStore::default());
        let mut s = state(new_copy(MIB, 2 * MIB, MIB, 64 * 1024));
        let mut last = 0.0;
        let mut w = writer(orig);
        run(&mut w, &mut j, &mut s, &p, &mut |_| {
            let r = p.lock().unwrap().report();
            assert!(r.percent >= last);
            last = r.percent;
            true
        })
        .unwrap();
        assert!(last > 0.0);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]
        /// Random moves with up to three power cuts at random writes (some
        /// torn half-way) always end with the exact source data at the
        /// destination and nothing else changed.
        #[test]
        fn power_cuts_never_lose_data(
            src_s in 0u64..64, dst_s in 0u64..64, len_s in 1u64..48,
            chunk_s in prop::sample::select(vec![1u64, 3, 8, 16, 64]),
            cuts in prop::collection::vec((0u64..40, any::<bool>()), 0..4),
            seed in any::<u64>(),
        ) {
            let total = 128 * SS;
            let len = len_s * SS;
            let src = (src_s * SS).min(total - len);
            let dst = (dst_s * SS).min(total - len);
            let orig = disk(total, seed);
            check_move(&orig, src, dst, len, chunk_s * SS, &cuts);
        }
    }
}
