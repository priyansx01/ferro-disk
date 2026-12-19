//! The PreOS agent executable. In WinPE it runs the queued job, prints a
//! progress line every second, writes a result file for Windows, and
//! exits so WinPE can restart into Windows.
//!
//! Usage: `ferrodisk-agent --job JOB --journal JOURNAL --result RESULT`
//!
//! The journal must be on a volume the job doesn't touch.

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    windows_main::run()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("ferrodisk-agent runs only on Windows (WinPE).");
    std::process::ExitCode::from(2)
}

#[cfg(windows)]
mod windows_main {
    use ferrodisk_core::guard::{Guard, Mode, SafeWriter};
    use ferrodisk_core::journal::{FileStore, Journal};
    use ferrodisk_fs::exec;
    use ferrodisk_preos::agent::{self, Outcome};
    use ferrodisk_preos::job::Job;
    use ferrodisk_pt::read_table;
    use ferrodisk_win::raw::RawDisk;
    use ferrodisk_win::volops::WinVolumes;
    use ferrodisk_win::{inventory, query};
    use std::path::PathBuf;
    use std::process::ExitCode;

    fn arg(name: &str) -> Option<PathBuf> {
        let a: Vec<String> = std::env::args().collect();
        a.iter()
            .position(|x| x == name)
            .and_then(|i| a.get(i + 1))
            .map(PathBuf::from)
    }

    fn fail(result: &std::path::Path, msg: String) -> ExitCode {
        eprintln!("{msg}");
        let o = Outcome {
            ok: false,
            message: msg.clone(),
            log: vec![msg],
        };
        let _ = std::fs::write(result, serde_json::to_vec_pretty(&o).unwrap_or_default());
        ExitCode::FAILURE
    }

    pub fn run() -> ExitCode {
        let (Some(job_path), Some(journal), Some(result)) = (arg("--job"), arg("--journal"), arg("--result"))
        else {
            eprintln!("usage: ferrodisk-agent --job JOB --journal JOURNAL --result RESULT");
            return ExitCode::from(2);
        };
        let job = match Job::read(&job_path) {
            Ok(j) => j,
            Err(e) => return fail(&result, e.to_string()),
        };
        let mut j = match FileStore::open(&journal) {
            Ok(s) => Journal::open(s),
            Err(e) => return fail(&result, format!("The journal couldn't be opened: {e}")),
        };
        let running = exec::interrupted(&mut j).map(|s| s.plan_id);
        let finished = agent::finished_plan(&mut j);
        // Every disk, identified afresh (numbers differ in WinPE).
        let snap = inventory::snapshot(1);
        let reports: Vec<_> = snap
            .disks
            .iter()
            .filter_map(|d| query::identify(&d.path).ok())
            .collect();
        let ids: Vec<_> = reports.iter().map(|r| r.identity.clone()).collect();
        let start = match agent::find_disk(&job, &ids, running.as_deref(), finished.as_deref()) {
            Ok(s) => s,
            Err(e) => return fail(&result, e.to_string()),
        };
        let i = start.disk();
        let rep = &reports[i];
        let Ok(plan) = agent::plan_id(&job) else {
            return fail(&result, "The plan in the job is no longer valid.".into());
        };
        let ext = exec::plan_extents_for(&job.base, &job.ops);
        let guard = Guard::new(Mode::PreOs);
        #[cfg(all(not(debug_assertions), feature = "physical-writes"))]
        let token = if job.confirmation.is_empty() {
            guard.authorize(&rep.identity, &ext, &plan)
        } else {
            guard.authorize_confirmed(&rep.identity, &job.confirmation, &ext, &plan)
        };
        #[cfg(not(all(not(debug_assertions), feature = "physical-writes")))]
        let token = guard.authorize(&rep.identity, &ext, &plan);
        let token = match token {
            Ok(t) => t,
            Err(e) => return fail(&result, e.to_string()),
        };
        let mut raw = match RawDisk::open_read(&rep.identity.device_path) {
            Ok(r) => r,
            Err(e) => return fail(&result, e.to_string()),
        };
        let table = read_table(&mut raw).ok();
        drop(raw);
        let mut vols = WinVolumes::new(&token, rep.number);
        let disk = match RawDisk::open_write(&rep.identity.device_path, &token) {
            Ok(d) => d,
            Err(e) => return fail(&result, e.to_string()),
        };
        let mut w = match SafeWriter::open(disk, token, &rep.identity) {
            Ok(w) => w,
            Err(e) => return fail(&result, e.to_string()),
        };
        println!(
            "Ferrodisk PreOS: running {} operation(s) on {}",
            job.ops.len(),
            rep.identity.model
        );
        let out = agent::run(
            &job,
            start,
            table.as_ref(),
            &mut w,
            &mut vols,
            &mut j,
            std::io::stdout(),
        );
        let _ = w.finish();
        println!("{}", out.message);
        let _ = std::fs::write(&result, serde_json::to_vec_pretty(&out).unwrap_or_default());
        if out.ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }
}
