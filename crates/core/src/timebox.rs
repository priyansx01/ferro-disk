//! Time-boxed work, so one slow or dead disk can't freeze the whole view
//! (FAILURE-MODES P1-2, L15).

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// Runs every job on its own thread and waits at most `limit` in total.
/// Jobs that haven't finished by then come back as `None`; their threads
/// are left to finish on their own and their results are dropped.
pub fn run_all<T, F>(jobs: Vec<F>, limit: Duration) -> Vec<Option<T>>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let n = jobs.len();
    for (i, job) in jobs.into_iter().enumerate() {
        let tx = tx.clone();
        thread::Builder::new()
            .name(format!("ferrodisk-job-{i}"))
            .spawn(move || {
                let _ = tx.send((i, job()));
            })
            .expect("spawn worker thread");
    }
    drop(tx);
    let mut out: Vec<Option<T>> = (0..n).map(|_| None).collect();
    let deadline = Instant::now() + limit;
    let mut got = 0;
    while got < n {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((i, v)) => {
                out[i] = Some(v);
                got += 1;
            }
            Err(_) => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumeration_times_out_slow_disk() {
        let jobs: Vec<Box<dyn FnOnce() -> u32 + Send>> = vec![
            Box::new(|| 1),
            Box::new(|| {
                thread::sleep(Duration::from_secs(5));
                2
            }),
            Box::new(|| 3),
        ];
        let start = Instant::now();
        let r = run_all(jobs, Duration::from_millis(300));
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(r, vec![Some(1), None, Some(3)]);
    }
}
