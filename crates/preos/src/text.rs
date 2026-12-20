//! The agent's console line, redrawn about once a second: phase, step,
//! percentage (which never goes down), speed and time left, and a note
//! when no work has finished for a while, so a slow step never looks hung.

use ferrodisk_core::progress::Report;

fn bytes_per_sec(v: f64) -> String {
    const UNITS: [&str; 4] = ["B/s", "KB/s", "MB/s", "GB/s"];
    let mut v = v;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    format!("{v:.0} {}", UNITS[i])
}

fn eta(s: u64) -> String {
    match s {
        0..=59 => format!("{s} s left"),
        60..=3599 => format!("{} min left", s.div_ceil(60)),
        _ => format!("{} h {} min left", s / 3600, (s % 3600) / 60),
    }
}

/// One progress line. `step` is "operation i of n".
pub fn line(r: &Report, step: (usize, usize)) -> String {
    let mut s = format!("Step {} of {}: {} - {:.0}%", step.0, step.1, r.phase, r.percent);
    if r.per_second > 0.0 {
        s.push_str(&format!(", {}", bytes_per_sec(r.per_second)));
    }
    if let Some(e) = r.eta_seconds {
        s.push_str(&format!(", {}", eta(e)));
    }
    if r.idle_seconds >= 30 {
        s.push_str(&format!(
            " (still working: this part can take a while; last progress {} s ago)",
            r.idle_seconds
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(percent: f64, per_second: f64, eta_seconds: Option<u64>, idle: u64) -> Report {
        Report {
            phase: "Moving data".into(),
            phase_index: 3,
            phases: 5,
            done: 1,
            total: 2,
            percent,
            per_second,
            eta_seconds,
            idle_seconds: idle,
        }
    }

    #[test]
    fn lines_read_plainly() {
        assert_eq!(
            line(&report(43.4, 120e6, Some(190), 0), (2, 5)),
            "Step 2 of 5: Moving data - 43%, 120 MB/s, 4 min left"
        );
        let slow = line(&report(99.0, 0.0, None, 45), (5, 5));
        assert!(slow.contains("still working"), "{slow}");
        assert!(line(&report(1.0, 0.0, Some(7300), 0), (1, 1)).contains("2 h 1 min left"));
    }
}
