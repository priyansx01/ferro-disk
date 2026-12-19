//! Kill-and-resume with a real process: a move on a harness image file is
//! killed (SIGKILL / TerminateProcess) at different points, run again until
//! it finishes, and the moved data is checked byte for byte.

use std::process::Command;
use std::time::Duration;

fn worker() -> Command {
    Command::new(env!("CARGO_BIN_EXE_fd-move-worker"))
}

fn kill_after_each(delays_ms: &[u64]) {
    let dir = tempfile::tempdir().unwrap();
    let harness = dir.path().join("ferrodisk-harness");
    std::fs::create_dir_all(&harness).unwrap();
    let img = harness.join("disk.img");
    assert!(worker().arg("setup").arg(&img).status().unwrap().success());
    let mut kills = 0;
    for &ms in delays_ms {
        let mut child = worker().arg("run").arg(&img).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(ms));
        match child.try_wait().unwrap() {
            Some(st) => {
                assert!(st.success(), "worker failed before the kill");
            }
            None => {
                child.kill().unwrap();
                let _ = child.wait();
                kills += 1;
            }
        }
    }
    // Run to the end.
    let st = worker().arg("run").arg(&img).status().unwrap();
    assert!(st.success(), "resume failed");
    let out = worker().arg("verify").arg(&img).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(kills > 0, "the worker was never killed mid-way");
}

#[test]
fn killed_early_during_hashing_and_parking() {
    kill_after_each(&[5, 20, 60]);
}

#[test]
fn killed_during_the_copy() {
    kill_after_each(&[250, 300, 200, 180]);
}

#[test]
fn killed_during_verify_or_final_table() {
    kill_after_each(&[700, 120, 650, 100, 900]);
}

/// The Phase 3 exit test: 200 kills at random moments across repeated
/// moves. After every move that gets to finish, the data is checked.
#[test]
fn two_hundred_random_kills() {
    let dir = tempfile::tempdir().unwrap();
    let harness = dir.path().join("ferrodisk-harness");
    std::fs::create_dir_all(&harness).unwrap();
    let img = harness.join("disk.img");
    let mut rng = ferrodisk_core::manifest::TestRng::new(200);
    let (mut kills, mut moves) = (0, 0);
    while kills < 200 {
        assert!(worker().arg("setup").arg(&img).status().unwrap().success());
        loop {
            let mut child = worker()
                .arg("run")
                .arg(&img)
                .env("FD_THROTTLE_MS", "40")
                .spawn()
                .unwrap();
            let mut b = [0u8; 2];
            rng.fill(&mut b);
            std::thread::sleep(Duration::from_millis(u16::from_le_bytes(b) as u64 % 450));
            if let Some(st) = child.try_wait().unwrap() {
                assert!(st.success(), "worker failed");
                break;
            }
            child.kill().unwrap();
            let _ = child.wait();
            kills += 1;
        }
        let out = worker().arg("verify").arg(&img).output().unwrap();
        assert!(
            out.status.success(),
            "after {kills} kills: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        moves += 1;
    }
    eprintln!("{kills} kills over {moves} moves, every move verified");
}
