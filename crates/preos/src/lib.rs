//! The PreOS agent (Phase 5).
//!
//! Operations on the volume Windows runs from (or one it holds locked) are
//! queued in Windows as a [`job::Job`] file, and run by the agent inside
//! WinPE, where nothing has them open.
//!
//! * [`job`] — the job file: the plan, the disk it is for, and a hash so a
//!   torn or edited file is refused.
//! * [`agent`] — finds the disk again (WinPE numbers disks differently),
//!   runs or resumes the plan through the same executor and journal as in
//!   Windows, logs every step, and writes a result for Windows to show.
//! * [`text`] — the agent's console progress line.
//! * [`bootcfg`] — `bcdedit` commands for a one-time start of the agent.

pub mod agent;
pub mod bootcfg;
pub mod job;
pub mod media;
pub mod text;
