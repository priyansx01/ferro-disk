//! The pending queue: what the user has asked for, not yet applied.
//!
//! Each operation is simulated when it is added, so the queue never holds a
//! plan that breaks the layout rules. Undo and redo move operations between
//! the queue and a redo stack. Apply runs only what is in the queue (G5),
//! and only if the disk hasn't changed since the plan was made (L1).

use crate::plan::{Layout, Op, PlanError, simulate};
use serde::Serialize;

#[derive(Debug, Clone)]
pub struct PendingQueue {
    base: Layout,
    generation: u64,
    ops: Vec<Op>,
    /// `states[i]` is the layout after `ops[..=i]`.
    states: Vec<Layout>,
    redo: Vec<Op>,
}

#[derive(Serialize)]
struct Hashed<'a> {
    generation: u64,
    base: &'a Layout,
    ops: &'a [Op],
}

impl PendingQueue {
    /// A queue planning against `base`, read from the disk in snapshot
    /// `generation`.
    pub fn new(base: Layout, generation: u64) -> Self {
        PendingQueue {
            base,
            generation,
            ops: Vec::new(),
            states: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn base(&self) -> &Layout {
        &self.base
    }

    /// The layout after every queued operation.
    pub fn current(&self) -> &Layout {
        self.states.last().unwrap_or(&self.base)
    }

    pub fn ops(&self) -> &[Op] {
        &self.ops
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Adds an operation if the simulator accepts it.
    pub fn push(&mut self, op: Op) -> Result<(), PlanError> {
        let next = simulate(self.current(), &op)?;
        self.ops.push(op);
        self.states.push(next);
        self.redo.clear();
        Ok(())
    }

    pub fn undo(&mut self) -> Option<Op> {
        let op = self.ops.pop()?;
        self.states.pop();
        self.redo.push(op.clone());
        Some(op)
    }

    pub fn redo(&mut self) -> Result<Option<Op>, PlanError> {
        let Some(op) = self.redo.pop() else {
            return Ok(None);
        };
        match simulate(self.current(), &op) {
            Ok(next) => {
                self.ops.push(op.clone());
                self.states.push(next);
                Ok(Some(op))
            }
            Err(e) => {
                self.redo.push(op);
                Err(e)
            }
        }
    }

    pub fn discard(&mut self) {
        self.ops.clear();
        self.states.clear();
        self.redo.clear();
    }

    /// A short id for this exact plan: the base layout, its generation and
    /// the operations. Shown to the user and stored in the journal.
    pub fn plan_id(&self) -> String {
        let json = serde_json::to_vec(&Hashed {
            generation: self.generation,
            base: &self.base,
            ops: &self.ops,
        })
        .expect("plans serialise");
        blake3::hash(&json).to_hex()[..16].to_string()
    }

    /// Refuses to apply a plan made from an older read of the disk.
    pub fn check_fresh(&self, current_generation: u64) -> Result<(), PlanError> {
        if current_generation != self.generation {
            Err(PlanError::Stale)
        } else {
            Ok(())
        }
    }

    /// Re-plans the same operations on a fresh read of the disk. If every
    /// operation still works the queue switches to the new base; otherwise
    /// it is left as it was and the failing operation is reported.
    pub fn rebase(&mut self, base: Layout, generation: u64) -> Result<(), (usize, PlanError)> {
        let mut states = Vec::with_capacity(self.ops.len());
        let mut cur = base.clone();
        for (i, op) in self.ops.iter().enumerate() {
            cur = simulate(&cur, op).map_err(|e| (i, e))?;
            states.push(cur.clone());
        }
        self.base = base;
        self.generation = generation;
        self.states = states;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{FsType, Style};
    use crate::units::{GIB, MIB};

    fn empty_gpt() -> Layout {
        Layout {
            disk_number: 1,
            size: 64 * GIB,
            sector: 512,
            style: Style::Gpt,
            parts: vec![],
            next_id: 1,
            letters_elsewhere: vec!['C'],
            protected: None,
        }
    }

    fn create(start: u64, len: u64) -> Op {
        Op::Create {
            start,
            len,
            fs: FsType::Ntfs,
            label: "Data".into(),
            letter: None,
            logical: false,
        }
    }

    #[test]
    fn queue_undo_redo() {
        let mut q = PendingQueue::new(empty_gpt(), 7);
        q.push(create(MIB, GIB)).unwrap();
        q.push(create(GIB + MIB, GIB)).unwrap();
        assert!(q.push(create(MIB, MIB)).is_err(), "overlap must be refused");
        assert_eq!(q.len(), 2);
        let id_two = q.plan_id();
        assert_eq!(q.undo(), Some(create(GIB + MIB, GIB)));
        assert_eq!(q.current().parts.len(), 1);
        assert_ne!(q.plan_id(), id_two);
        q.redo().unwrap();
        assert_eq!(q.plan_id(), id_two);
        q.undo();
        q.push(create(10 * GIB, GIB)).unwrap();
        assert!(!q.can_redo(), "a new operation clears redo");
        q.discard();
        assert!(q.is_empty());
        assert_eq!(q.current(), q.base());
    }

    #[test]
    fn apply_rejects_stale_snapshot() {
        let q = PendingQueue::new(empty_gpt(), 7);
        assert!(q.check_fresh(7).is_ok());
        assert_eq!(q.check_fresh(8), Err(PlanError::Stale));
        assert!(PlanError::Stale.to_string().contains("changed"));
    }

    #[test]
    fn replan_on_fresh_read_detects_changes() {
        let mut q = PendingQueue::new(empty_gpt(), 1);
        q.push(create(MIB, GIB)).unwrap();
        // The disk now has a partition where we planned ours.
        let mut fresh = empty_gpt();
        let mut other = PendingQueue::new(empty_gpt(), 0);
        other.push(create(MIB, 2 * GIB)).unwrap();
        fresh.parts = other.current().parts.clone();
        fresh.next_id = 2;
        let err = q.rebase(fresh, 2).unwrap_err();
        assert_eq!(err.0, 0);
        assert_eq!(q.generation(), 1, "queue unchanged after a failed rebase");
        assert!(q.rebase(empty_gpt(), 3).is_ok());
        assert_eq!(q.generation(), 3);
        assert!(q.check_fresh(3).is_ok());
    }

    #[test]
    fn apply_executes_only_queued_plan() {
        // The plan id covers base, generation and every op, so a different
        // plan can't be passed off as the one the user saw.
        let mut a = PendingQueue::new(empty_gpt(), 1);
        a.push(create(MIB, GIB)).unwrap();
        let mut b = PendingQueue::new(empty_gpt(), 1);
        b.push(create(MIB, 2 * GIB)).unwrap();
        assert_ne!(a.plan_id(), b.plan_id());
        let c = PendingQueue::new(empty_gpt(), 2);
        assert_ne!(PendingQueue::new(empty_gpt(), 1).plan_id(), c.plan_id());
    }
}
