use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub enum Ci {
    Pending,
    Passed,
    NoChecks,
    Merging,
    Failed(Vec<(String, String)>),
    Merged(String),
    Closed,
    Conflicts,
}

async fn gh(dir: &Path, args: &[&str], secs: u64) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new("gh");
    cmd.args(args).current_dir(dir).stdin(std::process::Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(std::time::Duration::from_secs(secs), cmd.output()).await {
        Ok(Ok(o)) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(Ok(o)) => Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
        Ok(Err(e)) => Err(format!("couldn't run gh: {e}")),
        Err(_) => Err("gh took too long".into()),
    }
}

pub const SETTLE_MS: u64 = 90_000;
pub const NO_CHECKS_MS: u64 = 5 * 60_000;

pub fn wait(ci: &Ci, checking_ms: u64, merge_asked: bool) -> bool {
    match ci {
        Ci::Pending => true,
        Ci::Passed | Ci::NoChecks if merge_asked => true,
        Ci::Passed => checking_ms < SETTLE_MS,
        Ci::NoChecks => checking_ms < NO_CHECKS_MS,
        _ => false,
    }
}

pub fn read(v: &serde_json::Value, required: &[String]) -> Ci {
    read_past(v, required, &[])
}

pub fn read_past(v: &serde_json::Value, required: &[String], theirs: &[String]) -> Ci {
    match v["state"].as_str() {
        Some("MERGED") => return Ci::Merged(v["mergeCommit"]["oid"].as_str().map(|s| s.chars().take(7).collect()).unwrap_or_default()),
        Some("CLOSED") => return Ci::Closed,
        _ => {}
    }
    if v["mergeable"].as_str() == Some("CONFLICTING") {
        return Ci::Conflicts;
    }
    let checks = v["statusCheckRollup"].as_array().cloned().unwrap_or_default();
    let mut failed = Vec::new();
    let mut waiting = false;
    let mut seen = Vec::new();
    for c in &checks {
        let name = c["name"].as_str().or(c["context"].as_str()).unwrap_or("a check").to_owned();
        seen.push(name.clone());
        let link = c["detailsUrl"].as_str().or(c["targetUrl"].as_str()).unwrap_or_default().to_owned();
        let outcome = c["conclusion"].as_str().filter(|s| !s.is_empty()).or(c["state"].as_str()).unwrap_or("").to_ascii_uppercase();
        let done = c["status"].as_str().is_none_or(|s| s.eq_ignore_ascii_case("COMPLETED")) && !outcome.is_empty();
        match outcome.as_str() {
            "FAILURE" | "ERROR" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" if done && theirs.contains(&name) => {}
            "FAILURE" | "ERROR" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" if done => failed.push((name, link)),
            "SUCCESS" | "NEUTRAL" | "SKIPPED" if done => {}
            _ => waiting = true,
        }
    }
    let missing = required.iter().any(|r| !seen.contains(r));
    if !failed.is_empty() {
        Ci::Failed(failed)
    } else if waiting || missing {
        Ci::Pending
    } else if checks.is_empty() {
        Ci::NoChecks
    } else {
        Ci::Passed
    }
}

pub async fn poll(repo: &Path, url: &str, required: &[String]) -> Result<Ci, String> {
    let out = gh(repo, &["pr", "view", url, "--json", "state,mergeCommit,statusCheckRollup,mergeable"], 60).await?;
    let v: serde_json::Value = serde_json::from_str(&out).map_err(|e| format!("gh's answer: {e}"))?;
    Ok(read(&v, required))
}

pub const THEIRS: &str = "fails there without this change too: ";

pub async fn poll_ours(repo: &Path, url: &str, required: &[String]) -> Result<(Ci, Vec<String>), String> {
    let out = gh(repo, &["pr", "view", url, "--json", "state,mergeCommit,statusCheckRollup,mergeable,baseRefName"], 60).await?;
    let v: serde_json::Value = serde_json::from_str(&out).map_err(|e| format!("gh's answer: {e}"))?;
    let first = read(&v, required);
    let Ci::Failed(failed) = &first else { return Ok((first, Vec::new())) };
    let base = v["baseRefName"].as_str().unwrap_or_default();
    let mut theirs = Vec::new();
    for (name, link) in failed {
        if fails_there_too(repo, base, name, link).await {
            theirs.push(name.clone());
        }
    }
    if theirs.is_empty() {
        return Ok((first, theirs));
    }
    Ok((read_past(&v, required, &theirs), theirs))
}

async fn fails_there_too(repo: &Path, base: &str, name: &str, link: &str) -> bool {
    static KNOWN: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, bool>>> = std::sync::LazyLock::new(Default::default);
    if let Some(known) = KNOWN.lock().ok().and_then(|k| k.get(link).copied()) {
        return known;
    }
    let Some(slug) = repo_of(link).filter(|_| job_id(link).is_some()) else { return false };
    let Ok(main) = gh(repo, &["api", &format!("repos/{slug}"), "--jq", ".default_branch"], 30).await else { return false };
    let mut branches = vec![base.trim().to_owned(), main.trim().to_owned()];
    branches.retain(|b| !b.is_empty());
    branches.dedup();
    let mut there = None;
    for b in branches {
        there = last_run(repo, &slug, &b, name).await;
        if there.is_some() {
            break;
        }
    }
    let same = match there {
        Some((false, at)) => match (whole_log(repo, &slug, link).await, whole_log(repo, &slug, &at).await) {
            (Some(here), Some(there)) => nothing_new(&here, &there),
            _ => return false,
        },
        _ => false,
    };
    if let Ok(mut k) = KNOWN.lock() {
        k.insert(link.to_owned(), same);
    }
    same
}

async fn last_run(repo: &Path, slug: &str, branch: &str, name: &str) -> Option<(bool, String)> {
    let shas = gh(repo, &["api", "-X", "GET", &format!("repos/{slug}/commits"), "-f", &format!("sha={branch}"), "-f", "per_page=5", "--jq", ".[].sha"], 30).await.ok()?;
    for sha in shas.lines() {
        let Ok(out) = gh(repo, &["api", "-X", "GET", &format!("repos/{slug}/commits/{sha}/check-runs"), "-f", &format!("check_name={name}")], 30).await else { continue };
        let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_default();
        let done = v["check_runs"].as_array().into_iter().flatten().find(|r| matches!(r["conclusion"].as_str(), Some("success" | "failure")));
        if let Some(r) = done {
            return Some((r["conclusion"] == "success", r["details_url"].as_str().unwrap_or_default().to_owned()));
        }
    }
    None
}

async fn whole_log(repo: &Path, slug: &str, link: &str) -> Option<String> {
    let log = gh(repo, &["run", "view", "--job", job_id(link)?, "--log-failed", "--repo", slug], 60).await.ok()?;
    Some(bare(&log)).filter(|l| !l.trim().is_empty())
}

fn shape(line: &str) -> Option<String> {
    let words: Vec<&str> = line.split_whitespace().map(|w| if w.chars().any(|c| c.is_ascii_digit()) { "#" } else { w }).collect();
    let said = words.join(" ");
    said.chars().any(char::is_alphabetic).then_some(said)
}

pub fn nothing_new(here: &str, there: &str) -> bool {
    let known: std::collections::HashSet<String> = there.lines().filter_map(shape).collect();
    let mut said = here.lines().filter_map(shape).peekable();
    said.peek().is_some() && said.all(|l| known.contains(&l))
}

pub async fn open_pr(ws: &Path) -> Option<String> {
    crate::ship::web_url(&ws.to_string_lossy())?;
    let out = gh(ws, &["pr", "view", "--json", "url,state"], 60).await.ok()?;
    let v: serde_json::Value = serde_json::from_str(&out).ok()?;
    (v["state"].as_str() == Some("OPEN")).then(|| v["url"].as_str().map(str::to_owned)).flatten()
}

pub fn run_id(link: &str) -> Option<&str> {
    let rest = link.split("/actions/runs/").nth(1)?;
    let id = rest.split(['/', '?', '#']).next()?;
    id.chars().all(|c| c.is_ascii_digit()).then_some(id).filter(|s| !s.is_empty())
}

fn job_id(link: &str) -> Option<&str> {
    let id = link.split("/job/").nth(1)?.split(['/', '?', '#']).next()?;
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit())).then_some(id)
}

fn bare(log: &str) -> String {
    static NOISE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").unwrap());
    static STAMP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^\u{feff}?\d{4}-\d\d-\d\dT[\d:.]+Z ?").unwrap());
    let lines: Vec<String> = log.lines().map(|l| STAMP.replace(l.splitn(3, '\t').last().unwrap_or(l), "").into_owned()).collect();
    NOISE.replace_all(&lines.join("\n"), "").into_owned()
}

fn repo_of(link: &str) -> Option<String> {
    Some(link.split_once("github.com/")?.1.split('/').take(2).collect::<Vec<_>>().join("/"))
}

pub async fn failed_log(repo: &Path, link: &str) -> Option<String> {
    let slug = repo_of(link)?;
    let run = run_id(link)?;
    let mut args = vec!["run", "view"];
    match job_id(link) {
        Some(job) => args.extend(["--job", job]),
        None => args.push(run),
    }
    args.extend(["--log-failed", "--repo", &slug]);
    let log = gh(repo, &args, 60).await.ok()?;
    Some(crate::proof::trimmed(&bare(&log))).filter(|l| !l.is_empty())
}

pub async fn why(repo: &Path, failed: &[(String, String)]) -> String {
    let mut out = String::new();
    let mut seen = Vec::new();
    for (name, link) in failed {
        out.push_str(&format!("✗ {name}\n"));
        let (Some(id), Some(slug)) = (run_id(link), repo_of(link)) else { continue };
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        if let Ok(log) = gh(repo, &["run", "view", id, "--log-failed", "--repo", &slug], 90).await {
            out.push_str(&crate::proof::trimmed(&log));
            out.push('\n');
        }
    }
    out.trim_end().to_owned()
}

pub async fn link_prs(dir: &Path, urls: &[String]) {
    for (i, url) in urls.iter().enumerate() {
        let others: Vec<&str> = urls.iter().filter(|u| *u != url).map(String::as_str).collect();
        let body = gh(dir, &["pr", "view", url, "--json", "body", "-q", ".body"], 30).await.unwrap_or_default();
        let note = format!("Part {} of {}, goes with {}. Land in this order: {}.", i + 1, urls.len(), others.join(", "), urls.join(", then "));
        let body = if body.trim().is_empty() { note } else { format!("{}\n\n{note}", body.trim()) };
        let _ = gh(dir, &["pr", "edit", url, "--body", &body], 30).await;
    }
}

pub async fn enable_auto(repo: &Path, url: &str) -> Result<(), String> {
    gh(repo, &["pr", "merge", url, "--auto", "--squash", "--body", ""], 60).await.map(|_| ())
}

pub async fn close(repo: &Path, url: &str) -> Result<(), String> {
    gh(repo, &["pr", "close", url], 60).await.map(|_| ())
}

pub async fn merge(repo: &Path, url: &str, closes: Option<u64>) -> Result<Ci, String> {
    let body = closes.map(|n| format!("Closes #{n}")).unwrap_or_default();
    let squash = ["pr", "merge", url, "--squash", "--body", &body];
    let mut asked = gh(repo, &squash, 120).await;
    if asked.as_ref().is_err_and(|e| e.contains("still a draft")) {
        gh(repo, &["pr", "ready", url], 60).await?;
        asked = gh(repo, &squash, 120).await;
    }
    if let Err(e) = asked {
        for _ in 0..5 {
            match poll(repo, url, &[]).await {
                Ok(Ci::Conflicts) => return Ok(Ci::Conflicts),
                Ok(Ci::Merged(sha)) => return Ok(Ci::Merged(sha)),
                _ => tokio::time::sleep(std::time::Duration::from_secs(3)).await,
            }
        }
        return Err(e);
    }
    for _ in 0..6 {
        match poll(repo, url, &[]).await {
            Ok(Ci::Merged(sha)) => return Ok(Ci::Merged(sha)),
            Ok(Ci::Closed) => return Ok(Ci::Closed),
            _ => tokio::time::sleep(std::time::Duration::from_secs(5)).await,
        }
    }
    Ok(Ci::Merging)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_pull_request_s_checks_read_as_waiting_passed_or_failed_with_where_to_look() {
        let pr = |checks: serde_json::Value| json!({"state": "OPEN", "statusCheckRollup": checks});
        let read = |v: &serde_json::Value| read(v, &[]);
        assert_eq!(read(&pr(json!([]))), Ci::NoChecks, "no checks isn't a pass: nothing tested it");
        assert_eq!(read(&pr(json!([{"name": "test", "status": "IN_PROGRESS", "conclusion": ""}]))), Ci::Pending);
        assert_eq!(read(&pr(json!([{"name": "test", "status": "COMPLETED", "conclusion": "SUCCESS"}, {"context": "vercel", "state": "SUCCESS"}]))), Ci::Passed);
        assert_eq!(
            read(&pr(json!([{"name": "lint", "status": "COMPLETED", "conclusion": "SUCCESS"}, {"name": "test", "status": "COMPLETED", "conclusion": "FAILURE", "detailsUrl": "https://github.com/o/r/actions/runs/123/job/9"}, {"name": "e2e", "status": "QUEUED", "conclusion": ""}]))),
            Ci::Failed(vec![("test".into(), "https://github.com/o/r/actions/runs/123/job/9".into())]),
            "one failure is enough to act on, without waiting for the rest"
        );
        assert_eq!(read(&json!({"state": "MERGED", "mergeCommit": {"oid": "abcdef123456"}})), Ci::Merged("abcdef1".into()));
        assert_eq!(read(&json!({"state": "CLOSED"})), Ci::Closed);
        assert_eq!(read(&json!({"state": "OPEN", "mergeable": "CONFLICTING", "statusCheckRollup": [{"name": "test", "status": "COMPLETED", "conclusion": "SUCCESS"}]})), Ci::Conflicts, "green checks on a branch main has moved past don't make it mergeable");
        assert_eq!(read(&json!({"state": "OPEN", "mergeable": "UNKNOWN", "statusCheckRollup": [{"name": "test", "status": "COMPLETED", "conclusion": "SUCCESS"}]})), Ci::Passed, "GitHub still working it out isn't a conflict");
        assert_eq!(run_id("https://github.com/o/r/actions/runs/123/job/9"), Some("123"));
        assert_eq!(run_id("https://vercel.com/x"), None);
        assert_eq!((job_id("https://github.com/o/r/actions/runs/123/job/9?pr=1"), job_id("https://github.com/o/r/actions/runs/123")), (Some("9"), None));
    }

    #[test]
    fn a_failure_the_base_has_too_isn_t_the_change_s_and_a_new_one_still_is() {
        let main = "│ high │ parse5: denial of service │\n│ Package │ domutils │\nFound 154 paths in 3.2s\n##[error]Process completed with exit code 1.";
        assert!(nothing_new("│ high │ parse5: denial of service │\nFound 161 paths in 2.9s\n##[error]Process completed with exit code 1.", main));
        assert!(!nothing_new("│ high │ parse5: denial of service │\n│ Package │ left-pad │", main), "an advisory only this change brings in is its own");
        assert!(!nothing_new("", main) && !nothing_new("12 34", main), "an empty log proves nothing");
        let pr = json!({"state": "OPEN", "statusCheckRollup": [{"name": "audit", "status": "COMPLETED", "conclusion": "FAILURE"}, {"name": "test", "status": "IN_PROGRESS", "conclusion": ""}]});
        assert_eq!(read_past(&pr, &[], &["audit".into()]), Ci::Pending, "the others are still waited for");
        let red = json!({"state": "OPEN", "statusCheckRollup": [{"name": "audit", "status": "COMPLETED", "conclusion": "FAILURE"}, {"name": "test", "status": "COMPLETED", "conclusion": "FAILURE"}]});
        assert_eq!(read_past(&red, &[], &["audit".into()]), Ci::Failed(vec![("test".into(), String::new())]));
        assert_eq!(read_past(&json!({"state": "OPEN", "statusCheckRollup": [{"name": "audit", "status": "COMPLETED", "conclusion": "FAILURE"}]}), &[], &["audit".into()]), Ci::Passed);
    }

    #[test]
    fn a_job_s_log_is_shown_without_its_columns_times_and_colours() {
        let log = "test\tRun tests\t2026-01-01T10:00:00.1234567Z \u{1b}[31merror\u{1b}[0m: it broke\nplain line";
        assert_eq!(bare(log), "error: it broke\nplain line");
    }

    #[test]
    fn a_pass_is_trusted_only_once_checks_had_time_to_show_up_and_a_merge_only_once_seen() {
        assert!(wait(&Ci::Passed, 1_000, false), "a check that finished first can't speak for ones not queued yet");
        assert!(!wait(&Ci::Passed, SETTLE_MS, false));
        assert!(wait(&Ci::NoChecks, SETTLE_MS, false), "CI may not have started");
        assert!(!wait(&Ci::NoChecks, NO_CHECKS_MS, false));
        assert!(wait(&Ci::Passed, NO_CHECKS_MS, true), "asked to merge: waits for GitHub to say it merged");
        assert!(!wait(&Ci::Merged("abc".into()), 0, true));
        assert!(!wait(&Ci::Failed(vec![]), 0, false), "a failure is acted on at once");
        assert!(!wait(&Ci::Merging, 0, false));
    }

    #[test]
    fn a_required_check_that_hasnt_shown_up_yet_is_waited_for() {
        let pr = |checks: serde_json::Value| json!({"state": "OPEN", "statusCheckRollup": checks});
        let required = ["test".to_owned(), "e2e".to_owned()];
        let lint_done = pr(json!([{"name": "lint", "status": "COMPLETED", "conclusion": "SUCCESS"}]));
        assert_eq!(read(&lint_done, &required), Ci::Pending, "lint passing says nothing about tests that haven't started");
        assert_eq!(read(&pr(json!([])), &required), Ci::Pending);
        let all = pr(json!([{"name": "test", "status": "COMPLETED", "conclusion": "SUCCESS"}, {"name": "e2e", "status": "COMPLETED", "conclusion": "SUCCESS"}]));
        assert_eq!(read(&all, &required), Ci::Passed);
        let red = pr(json!([{"name": "test", "status": "COMPLETED", "conclusion": "FAILURE"}]));
        assert!(matches!(read(&red, &required), Ci::Failed(_)), "a failure counts even while a required check is still missing");
    }
}
