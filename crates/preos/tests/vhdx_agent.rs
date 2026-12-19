//! The agent executable end to end on a VHDX (in Windows, not WinPE: the
//! boot into WinPE can't be done on a hosted runner). A job shrinks and
//! moves an NTFS volume full of files; the agent is killed part-way, run
//! again, and the files and chkdsk are checked. Elevated, `--ignored`.
#![cfg(windows)]

use ferrodisk_core::manifest::{Manifest, fill_dir};
use ferrodisk_core::plan::{Layout, Op};
use ferrodisk_core::units::MIB;
use ferrodisk_preos::agent::Outcome;
use ferrodisk_preos::job::{DiskMatch, Job};
use ferrodisk_win::{inventory, query, volumes};
use std::process::Command;
use std::time::Duration;
use xtask::{harness_dir, win};

#[test]
#[ignore = "attaches a VHDX; run elevated on Windows with --ignored"]
fn agent_runs_a_queued_move_and_resumes_after_a_kill() {
    let dir = harness_dir().unwrap();
    let name = "pre-agent";
    let _ = win::detach(&dir, name);
    win::delete(&dir, name).unwrap();
    win::create(&dir, name, 1024 * MIB, 512).unwrap();
    let phys = win::attach(&dir, name).unwrap();
    let mnt = win::partition(&dir, name).unwrap().join("ferrodisk-test");
    std::fs::create_dir_all(&mnt).unwrap();
    fill_dir(&mnt, 200, 150 * MIB, 51).unwrap();
    let want = Manifest::build(&mnt).unwrap();

    let snap = inventory::snapshot(1);
    let info = snap
        .disks
        .iter()
        .find(|d| d.path.eq_ignore_ascii_case(&phys))
        .unwrap()
        .clone();
    let base = Layout::from_disk(&info, vec![]).for_preos();
    let id = base.parts[0].id;
    let start = base.parts[0].start;
    let rep = query::identify(&phys).unwrap();
    let job = Job {
        format: 1,
        disk: DiskMatch::of(&rep.identity),
        base,
        generation: snap.generation,
        ops: vec![
            Op::Resize {
                id,
                new_len: 400 * MIB,
            },
            Op::Move {
                id,
                new_start: start + 300 * MIB,
            },
        ],
        summary: vec!["Shrink to 400 MiB".into(), "Move 300 MiB to the right".into()],
        confirmation: String::new(),
    };
    let jobdir = dir.join("preos");
    let _ = std::fs::remove_dir_all(&jobdir);
    let job_path = jobdir.join("job.fdjob");
    job.write(&job_path).unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_ferrodisk-agent"))
            .args(["--job", &job_path.to_string_lossy()])
            .args(["--journal", &jobdir.join("journal.fdj").to_string_lossy()])
            .args(["--result", &jobdir.join("result.json").to_string_lossy()])
            .spawn()
            .unwrap()
    };
    // First start: killed after a few seconds (if it hasn't finished).
    let mut child = run();
    std::thread::sleep(Duration::from_secs(4));
    let killed = child.try_wait().unwrap().is_none();
    if killed {
        child.kill().unwrap();
    }
    let _ = child.wait();
    eprintln!("agent killed mid-job: {killed}");
    // Second start carries on (or finds the job already done).
    let st = run().wait().unwrap();
    let out: Outcome = serde_json::from_slice(&std::fs::read(jobdir.join("result.json")).unwrap()).unwrap();
    if killed || st.success() {
        assert!(out.ok || !killed, "{out:?}");
    }
    std::thread::sleep(Duration::from_secs(3));
    let snap = inventory::snapshot(2);
    let info = snap
        .disks
        .iter()
        .find(|d| d.path.eq_ignore_ascii_case(&phys))
        .unwrap();
    assert_eq!(
        info.partitions[0].start,
        start + 300 * MIB,
        "{:?} / {out:?}",
        info.partitions
    );
    assert_eq!(info.partitions[0].len, 400 * MIB);
    // Mount and check.
    let folder = dir.join("mnt").join("pre-agent-check");
    std::fs::create_dir_all(&folder).unwrap();
    let vol = volumes::list()
        .unwrap()
        .into_iter()
        .find(|v| {
            query::volume_extents(&v.guid_path)
                .ok()
                .is_some_and(|e| e.len() == 1 && e[0].disk == info.number && e[0].offset == start + 300 * MIB)
        })
        .expect("the moved volume is back");
    if !vol
        .mount_paths
        .iter()
        .any(|m| m.starts_with(&*folder.to_string_lossy()))
    {
        volumes::mount_at(&vol.guid_path, &folder.to_string_lossy()).unwrap();
    }
    let diff = want.compare(&Manifest::build(&folder.join("ferrodisk-test")).unwrap());
    assert!(diff.is_empty(), "files changed: {diff:?}");
    let o = Command::new("chkdsk")
        .arg(folder.to_string_lossy().trim_end_matches('\\'))
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stdout));
    let _ = volumes::unmount_folder(&folder.to_string_lossy());
    let _ = win::detach(&dir, name);
    let _ = win::delete(&dir, name);
}
