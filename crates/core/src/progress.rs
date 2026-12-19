//! Progress that never looks frozen and never goes backwards (L3, L13).
//!
//! A job has named phases, each with a weight. Progress inside a phase is
//! done/total work units. The overall percentage only ever goes up, and a
//! ticker reports at a fixed rate even when no work completed, with how long
//! it has been since the last unit of work, so the UI can say "still
//! working" instead of looking hung.

use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Phase {
    /// Plain description shown to the user, such as "Copying data".
    pub name: String,
    pub weight: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Report {
    pub phase: String,
    pub phase_index: usize,
    pub phases: usize,
    pub done: u64,
    pub total: u64,
    /// 0..=100, never lower than the previous report.
    pub percent: f64,
    pub per_second: f64,
    pub eta_seconds: Option<u64>,
    /// Seconds since the last completed unit of work.
    pub idle_seconds: u64,
}

#[derive(Debug)]
pub struct Progress {
    phases: Vec<Phase>,
    index: usize,
    done: u64,
    total: u64,
    phase_started: Instant,
    last_work: Instant,
    high_water: f64,
}

impl Progress {
    pub fn new(phases: Vec<Phase>) -> Self {
        assert!(!phases.is_empty());
        let now = Instant::now();
        Progress {
            phases,
            index: 0,
            done: 0,
            total: 0,
            phase_started: now,
            last_work: now,
            high_water: 0.0,
        }
    }

    /// Starts phase `index` with `total` units of work. Going back to an
    /// earlier phase is allowed (a retry) but the percentage doesn't drop.
    pub fn start_phase(&mut self, index: usize, total: u64) {
        self.index = index.min(self.phases.len() - 1);
        self.done = 0;
        self.total = total;
        self.phase_started = Instant::now();
        self.last_work = self.phase_started;
    }

    pub fn advance(&mut self, units: u64) {
        self.done = (self.done + units).min(self.total);
        self.last_work = Instant::now();
    }

    /// Sets absolute progress in the phase (clamped to the total).
    pub fn set_done(&mut self, done: u64) {
        self.done = done.min(self.total);
        self.last_work = Instant::now();
    }

    fn raw_percent(&self) -> f64 {
        let sum: f64 = self
            .phases
            .iter()
            .map(|p| p.weight.max(0.0))
            .sum::<f64>()
            .max(f64::MIN_POSITIVE);
        let before: f64 = self.phases[..self.index].iter().map(|p| p.weight.max(0.0)).sum();
        let frac = if self.total == 0 {
            0.0
        } else {
            self.done as f64 / self.total as f64
        };
        ((before + frac * self.phases[self.index].weight.max(0.0)) / sum * 100.0).clamp(0.0, 100.0)
    }

    pub fn report(&mut self) -> Report {
        let p = self.raw_percent();
        if p > self.high_water {
            self.high_water = p;
        }
        let secs = self.phase_started.elapsed().as_secs_f64();
        let per_second = if secs > 0.0 { self.done as f64 / secs } else { 0.0 };
        let eta_seconds = (per_second > 0.0 && self.total >= self.done)
            .then(|| ((self.total - self.done) as f64 / per_second) as u64);
        Report {
            phase: self.phases[self.index].name.clone(),
            phase_index: self.index,
            phases: self.phases.len(),
            done: self.done,
            total: self.total,
            percent: self.high_water,
            per_second,
            eta_seconds,
            idle_seconds: self.last_work.elapsed().as_secs(),
        }
    }
}

/// Calls `f` with a report every `every` until the returned guard drops.
pub fn spawn_ticker(
    progress: Arc<Mutex<Progress>>,
    every: Duration,
    f: impl Fn(Report) + Send + 'static,
) -> TickerGuard {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s2 = stop.clone();
    let handle = std::thread::spawn(move || {
        while !s2.load(std::sync::atomic::Ordering::SeqCst) {
            let r = progress.lock().map(|mut p| p.report());
            if let Ok(r) = r {
                f(r);
            }
            std::thread::sleep(every);
        }
    });
    TickerGuard {
        stop,
        handle: Some(handle),
    }
}

#[derive(Debug)]
pub struct TickerGuard {
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for TickerGuard {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn phases() -> Vec<Phase> {
        vec![
            Phase {
                name: "Checking".into(),
                weight: 1.0,
            },
            Phase {
                name: "Copying data".into(),
                weight: 8.0,
            },
            Phase {
                name: "Verifying".into(),
                weight: 1.0,
            },
        ]
    }

    #[test]
    fn progress_heartbeat_never_stalls() {
        let p = Arc::new(Mutex::new(Progress::new(phases())));
        p.lock().unwrap().start_phase(1, 100);
        let (tx, rx) = std::sync::mpsc::channel();
        let guard = spawn_ticker(p.clone(), Duration::from_millis(100), move |r| {
            let _ = tx.send(r);
        });
        std::thread::sleep(Duration::from_millis(650));
        drop(guard);
        let reports: Vec<Report> = rx.try_iter().collect();
        assert!(reports.len() >= 4, "only {} reports while idle", reports.len());
        assert!(reports.iter().all(|r| r.phase == "Copying data"));
    }

    #[test]
    fn eta_and_phases() {
        let mut p = Progress::new(phases());
        p.start_phase(0, 10);
        p.advance(10);
        assert!((p.report().percent - 10.0).abs() < 1e-9);
        p.start_phase(1, 4);
        p.advance(2);
        assert!((p.report().percent - 50.0).abs() < 1e-9);
        p.start_phase(2, 1);
        p.advance(5);
        assert!((p.report().percent - 100.0).abs() < 1e-9);
    }

    proptest! {
        #[test]
        fn progress_never_decreases(steps in prop::collection::vec((0usize..4, 0u64..1000, 0u64..2000), 1..60)) {
            let mut p = Progress::new(phases());
            let mut last = 0.0;
            for (phase, total, done) in steps {
                if phase == 3 {
                    p.set_done(done);
                } else {
                    p.start_phase(phase, total);
                    p.advance(done);
                }
                let r = p.report();
                prop_assert!(r.percent >= last);
                prop_assert!(r.percent <= 100.0);
                last = r.percent;
            }
        }
    }
}
