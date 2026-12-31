use std::path::Path;

pub fn metrics(tasks: &[tessel_proto::task::Task], cost_of: impl Fn(&tessel_proto::task::Task) -> f64, reverted: &[String]) -> tessel_proto::views::Metrics {
    use tessel_proto::task::TaskState;
    let count = |s: &[TaskState]| tasks.iter().filter(|t| s.contains(&t.state)).count() as u32;
    let landed: Vec<&tessel_proto::task::Task> = tasks.iter().filter(|t| t.state == TaskState::Landed).collect();
    let cost_landed: f64 = landed.iter().map(|t| cost_of(t)).sum::<f64>() + 0.0;
    tessel_proto::views::Metrics {
        landed: landed.len() as u32,
        review: count(&[TaskState::Review]),
        working: count(&[TaskState::Running, TaskState::Proving, TaskState::Landing]),
        ready: count(&[TaskState::Ready]),
        dropped: count(&[TaskState::Dropped]),
        cost_per_landed: if landed.is_empty() { 0.0 } else { cost_landed / landed.len() as f64 },
        waste: tasks.iter().filter(|t| t.state == TaskState::Dropped).map(&cost_of).sum::<f64>() + 0.0,
        escaped: landed.iter().filter(|t| t.landed.as_ref().is_some_and(|sha| reverted.iter().any(|r| r.starts_with(sha.as_str()) || sha.starts_with(r.as_str())))).count() as u32,
        lenses: Vec::new(),
        spend: Vec::new(),
        tokens_today: Default::default(),
        week_today: None,
        machine: None,
    }
}

pub fn disk(dir: &Path) -> (u64, u64) {
    std::ffi::CString::new(dir.as_os_str().as_encoded_bytes())
        .ok()
        .and_then(|c| {
            let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
            (unsafe { libc::statvfs(c.as_ptr(), &mut st) } == 0).then(|| (st.f_bavail as u64 * st.f_frsize as u64, st.f_blocks as u64 * st.f_frsize as u64))
        })
        .unwrap_or((0, 0))
}

pub fn machine(dir: &Path, agents: u32) -> tessel_proto::views::Machine {
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
    let mut loads = [0f64; 3];
    let load = if unsafe { libc::getloadavg(loads.as_mut_ptr(), 3) } >= 1 { loads[0] } else { 0.0 };
    let (disk_free, disk_total) = disk(dir);
    tessel_proto::views::Machine { cpus, load, disk_free, disk_total, agents }
}

pub async fn reverted(repo: &Path) -> Vec<String> {
    let main = crate::ship::main_branch(repo).await;
    let log = crate::ship::git(repo, &["log", "--format=%B", "-n", "500", &main]).await.unwrap_or_default();
    log.lines().filter_map(|l| l.trim().strip_prefix("This reverts commit ")).map(|s| s.trim_end_matches('.').to_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessel_proto::task::{Task, TaskState};

    fn task(id: &str, state: TaskState, landed: Option<&str>) -> Task {
        Task { about: None, tweaks: None, starts: None, id: id.into(), title: id.into(), spec: String::new(), repo: "/r".into(), state, deps: vec![], parent: None, session: None, notes: vec![], plan: false, attempts: 0, troubles: vec![], proof_cost_usd: 0.1, budget_usd: None, risk: None, landed: landed.map(str::to_owned), pr: None, issue: None, attachments: vec![], land: None, ask: None, summary: None, changes: vec![], review: None, cleared: false, shots: vec![], files: vec![], options: vec![], building: None, source: None, filed_by: None, link: None, failure: None, tokens: None, week_share: None, also: Vec::new(), outcome: None, snoozed: None, branch: None, resume: None, early: None, live: None, stands: None, accept: Vec::new(), walk: false, tried: Vec::new(), found: Vec::new(), due_ms: None, onto: None, finish: None, worker: None, created_ms: 0, updated_ms: 0 }
    }

    #[tokio::test]
    async fn a_reverted_commit_is_found_in_the_main_branch_history() {
        let dir = tempfile::tempdir().unwrap();
        let sh = |args: &[&str]| {
            let o = std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap();
            assert!(o.status.success(), "{args:?} {}", String::from_utf8_lossy(&o.stderr));
            String::from_utf8_lossy(&o.stdout).trim().to_owned()
        };
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"]] {
            sh(a);
        }
        std::fs::write(dir.path().join("a.txt"), "1").unwrap();
        sh(&["add", "-A"]);
        sh(&["commit", "-q", "-m", "feat: one"]);
        std::fs::write(dir.path().join("a.txt"), "2").unwrap();
        sh(&["commit", "-q", "-am", "fix: two"]);
        let landed = sh(&["rev-parse", "--short", "HEAD"]);
        sh(&["revert", "--no-edit", "HEAD"]);
        let found = reverted(dir.path()).await;
        assert!(found.iter().any(|r| r.starts_with(&landed)), "{found:?} vs {landed}");
    }

    #[test]
    fn the_numbers_that_matter_are_cost_per_landed_change_waste_and_what_escaped() {
        let tasks = vec![task("a", TaskState::Landed, Some("abc1234")), task("b", TaskState::Landed, Some("def5678")), task("c", TaskState::Dropped, None), task("d", TaskState::Review, None), task("e", TaskState::Running, None)];
        let m = metrics(&tasks, |t| if t.id == "a" { 0.3 } else { 0.1 }, &["abc1234ffffffff".to_owned()]);
        assert_eq!((m.landed, m.review, m.working, m.dropped, m.escaped), (2, 1, 1, 1, 1));
        assert!((m.cost_per_landed - 0.2).abs() < 1e-9);
        assert!((m.waste - 0.1).abs() < 1e-9);
    }
}
