//! FAILURE-MODES P0-8: FAILURE-MODES.md must not drift from the code.
//!
//! Every row has a known status. Every row marked `guarded` or `tested`
//! names tests in backticks (or says `CI ...` for a CI-job check), and each named test must exist as a `fn` in
//! the workspace (a trailing `*` matches a prefix). Row ids are unique.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        if p.is_dir() {
            if name != "target" && !name.starts_with('.') {
                rust_sources(&p, out);
            }
        } else if name.ends_with(".rs") {
            out.push(p);
        }
    }
}

fn function_names() -> HashSet<String> {
    let mut files = Vec::new();
    for d in ["crates", "xtask", "tests"] {
        rust_sources(&workspace().join(d), &mut files);
    }
    let mut names = HashSet::new();
    for f in files {
        let text = fs::read_to_string(&f).unwrap();
        for line in text.lines() {
            let l = line.trim_start();
            if let Some(rest) = l.strip_prefix("fn ").or_else(|| l.strip_prefix("pub fn ")) {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                names.insert(name);
            }
        }
    }
    names
}

#[derive(Debug)]
struct Row {
    id: String,
    status: String,
    tests: Vec<String>,
    /// The row is checked by a CI job rather than a named test.
    ci_check: bool,
}

fn rows(md: &str) -> Vec<Row> {
    let mut out = Vec::new();
    let mut header: Option<Vec<String>> = None;
    for line in md.lines() {
        let line = line.trim();
        if !line.starts_with('|') {
            header = None;
            continue;
        }
        let cells: Vec<String> = line
            .trim_matches('|')
            .split('|')
            .map(|c| c.trim().to_string())
            .collect();
        if cells
            .iter()
            .all(|c| c.chars().all(|ch| ch == '-' || ch == ':' || ch == ' '))
        {
            continue;
        }
        match &header {
            None => header = Some(cells),
            Some(h) => {
                let col = |name: &str| h.iter().position(|c| c == name);
                let (Some(i), Some(s), Some(t)) = (col("#"), col("Status"), col("Test")) else {
                    continue;
                };
                let tests = cells[t]
                    .split('`')
                    .skip(1)
                    .step_by(2)
                    .filter(|n| {
                        n.chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '*')
                    })
                    .map(str::to_string)
                    .collect();
                out.push(Row {
                    id: cells[i].clone(),
                    status: cells[s].clone(),
                    tests,
                    ci_check: cells[t].starts_with("CI "),
                });
            }
        }
    }
    out
}

#[test]
fn failure_modes_tests_exist() {
    let md = fs::read_to_string(workspace().join("FAILURE-MODES.md")).unwrap();
    let rows = rows(&md);
    assert!(rows.len() >= 30, "parsed only {} rows", rows.len());
    let fns = function_names();
    let mut ids = HashSet::new();
    let mut problems = Vec::new();
    for r in &rows {
        if !ids.insert(r.id.clone()) {
            problems.push(format!("{}: duplicate id", r.id));
        }
        if !["planned", "guarded", "tested"].contains(&r.status.as_str()) {
            problems.push(format!("{}: unknown status {:?}", r.id, r.status));
        }
        if r.status == "planned" {
            continue;
        }
        if r.tests.is_empty() && !r.ci_check {
            problems.push(format!("{}: marked {} but names no test", r.id, r.status));
        }
        for t in &r.tests {
            let found = match t.strip_suffix('*') {
                Some(prefix) => fns.iter().any(|f| f.starts_with(prefix)),
                None => fns.contains(t),
            };
            if !found {
                problems.push(format!("{}: test `{t}` does not exist", r.id));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "FAILURE-MODES.md is out of date:\n{}",
        problems.join("\n")
    );
}

#[test]
fn lint_catches_a_missing_test() {
    let md = "| # | Failure | Guard | Test | Phase | Status |\n|---|---|---|---|---|---|\n| X1 | a | b | `no_such_test_anywhere` | 0 | tested |\n";
    let r = rows(md);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].tests, ["no_such_test_anywhere"]);
    assert!(!function_names().contains("no_such_test_anywhere"));
}
