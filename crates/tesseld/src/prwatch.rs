use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const MAX_WAKES: u32 = 10;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Followed {
    #[serde(default)]
    pub seen: HashSet<String>,
    #[serde(default)]
    pub wakes: u32,
}

fn path(home: &Path) -> PathBuf {
    home.join("pr_feedback.json")
}

pub fn load(home: &Path) -> HashMap<String, Followed> {
    std::fs::read(path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save(home: &Path, all: &HashMap<String, Followed>) {
    if let Ok(b) = serde_json::to_vec_pretty(all) {
        let _ = std::fs::write(path(home), b);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Feedback {
    pub ids: Vec<String>,
    pub text: String,
    pub head: String,
    pub number: u64,
}

async fn gh(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new("gh");
    cmd.args(args).current_dir(dir).stdin(std::process::Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(std::time::Duration::from_secs(60), cmd.output()).await {
        Ok(Ok(o)) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(Ok(o)) => Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
        Ok(Err(e)) => Err(format!("couldn't run gh: {e}")),
        Err(_) => Err("gh took too long".into()),
    }
}

pub async fn read(repo: &Path, url: &str, seen: &HashSet<String>) -> Result<Option<Feedback>, String> {
    let out = gh(repo, &["pr", "view", url, "--json", "number,state,mergeable,headRefName,statusCheckRollup,reviews,comments"]).await?;
    let pr: Value = serde_json::from_str(&out).map_err(|e| format!("gh's answer: {e}"))?;
    if pr["state"].as_str() != Some("OPEN") {
        return Ok(None);
    }
    let slug = url.strip_prefix("https://github.com/").map(|r| r.split('/').take(2).collect::<Vec<_>>().join("/")).unwrap_or_default();
    let number = pr["number"].as_u64().unwrap_or(0);
    let inline = match gh(repo, &["api", &format!("repos/{slug}/pulls/{number}/comments")]).await {
        Ok(text) => serde_json::from_str(&text).unwrap_or(Value::Null),
        Err(_) => Value::Null,
    };
    Ok(digest(&pr, &inline, seen, url))
}

fn said(body: &str) -> bool {
    !body.trim().is_empty() && !body.contains(crate::mentions::MARK) && crate::mentions::asked(body).is_none()
}

fn author(v: &Value) -> String {
    v["author"]["login"].as_str().or(v["user"]["login"].as_str()).unwrap_or("someone").to_owned()
}

fn one_line(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 600 { format!("{}…", flat.chars().take(600).collect::<String>()) } else { flat }
}

pub fn digest(pr: &Value, inline: &Value, seen: &HashSet<String>, url: &str) -> Option<Feedback> {
    let mut items: Vec<(String, String)> = Vec::new();
    for r in pr["reviews"].as_array().into_iter().flatten() {
        let body = r["body"].as_str().unwrap_or("");
        let state = r["state"].as_str().unwrap_or("");
        let id = r["id"].as_str().map(str::to_owned).or_else(|| r["id"].as_u64().map(|n| n.to_string())).unwrap_or_default();
        if state == "CHANGES_REQUESTED" || said(body) {
            if body.contains(crate::mentions::MARK) {
                continue;
            }
            let what = if body.trim().is_empty() { "asked for changes".to_owned() } else { one_line(body) };
            items.push((format!("review:{id}"), format!("- A review by {} ({}): {what}", author(r), state.to_lowercase().replace('_', " "))));
        }
    }
    for c in pr["comments"].as_array().into_iter().flatten() {
        let body = c["body"].as_str().unwrap_or("");
        if said(body) {
            let id = c["id"].as_str().map(str::to_owned).or_else(|| c["id"].as_u64().map(|n| n.to_string())).unwrap_or_default();
            items.push((format!("comment:{id}"), format!("- A comment by {}: {}", author(c), one_line(body))));
        }
    }
    for c in inline.as_array().into_iter().flatten() {
        let body = c["body"].as_str().unwrap_or("");
        if said(body) {
            let id = c["id"].as_u64().map(|n| n.to_string()).unwrap_or_default();
            let at = match (c["path"].as_str(), c["line"].as_u64().or(c["original_line"].as_u64())) {
                (Some(p), Some(l)) => format!(" on {p}:{l}"),
                (Some(p), None) => format!(" on {p}"),
                _ => String::new(),
            };
            items.push((format!("inline:{id}"), format!("- A review comment by {}{at}: {}", author(c), one_line(body))));
        }
    }
    if pr["mergeable"].as_str() == Some("CONFLICTING") {
        items.push(("conflict".into(), "- It conflicts with the branch it merges into: rebase onto it and resolve the conflicts.".into()));
    }
    for c in pr["statusCheckRollup"].as_array().into_iter().flatten() {
        let outcome = c["conclusion"].as_str().filter(|s| !s.is_empty()).or(c["state"].as_str()).unwrap_or("").to_ascii_uppercase();
        if matches!(outcome.as_str(), "FAILURE" | "ERROR" | "TIMED_OUT" | "STARTUP_FAILURE") {
            let name = c["name"].as_str().or(c["context"].as_str()).unwrap_or("a check");
            let when = c["completedAt"].as_str().or(c["detailsUrl"].as_str()).or(c["targetUrl"].as_str()).unwrap_or("");
            items.push((format!("check:{name}:{when}"), format!("- The check {name} failed{}", c["detailsUrl"].as_str().map(|u| format!(": {u}")).unwrap_or_default())));
        }
    }
    let new: Vec<(String, String)> = items.into_iter().filter(|(id, _)| !seen.contains(id)).collect();
    if new.is_empty() {
        return None;
    }
    let lines: Vec<String> = new.iter().map(|(_, l)| l.clone()).collect();
    Some(Feedback {
        ids: new.into_iter().map(|(id, _)| id).collect(),
        text: format!("New on its pull request {url}:\n{}\n\nAddress each of these on the same branch so the pull request updates, then stop.", lines.join("\n")),
        head: pr["headRefName"].as_str().unwrap_or_default().to_owned(),
        number: pr["number"].as_u64().unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pr() -> Value {
        json!({
            "number": 42, "state": "OPEN", "mergeable": "MERGEABLE", "headRefName": "tessel/t1-fix",
            "reviews": [
                {"id": "R1", "state": "CHANGES_REQUESTED", "body": "", "author": {"login": "seb"}},
                {"id": "R2", "state": "COMMENTED", "body": "the retry should cap at 5m", "author": {"login": "seb"}},
                {"id": "R3", "state": "APPROVED", "body": "", "author": {"login": "seb"}}
            ],
            "comments": [
                {"id": "C1", "body": "Opened https://x\n\n<!-- tessel -->", "author": {"login": "seb"}},
                {"id": "C2", "body": "@tessel also rename it", "author": {"login": "seb"}},
                {"id": "C3", "body": "why does this poll?", "author": {"login": "ana"}}
            ],
            "statusCheckRollup": [{"name": "test", "conclusion": "FAILURE", "completedAt": "T1", "detailsUrl": "https://ci/1"}, {"name": "lint", "conclusion": "SUCCESS"}]
        })
    }

    #[test]
    fn new_feedback_is_gathered_into_one_message_and_tessel_s_own_words_are_left_out() {
        let inline = json!([{"id": 9, "path": "src/a.rs", "line": 12, "body": "unwrap here panics", "user": {"login": "ana"}}]);
        let f = digest(&pr(), &inline, &HashSet::new(), "https://github.com/o/r/pull/42").unwrap();
        assert_eq!(f.ids, vec!["review:R1", "review:R2", "comment:C3", "inline:9", "check:test:T1"]);
        assert!(f.text.contains("asked for changes") && f.text.contains("cap at 5m") && f.text.contains("why does this poll?"));
        assert!(f.text.contains("src/a.rs:12") && f.text.contains("The check test failed"));
        assert!(!f.text.contains("Opened"), "its own comment isn't feedback");
        assert!(!f.text.contains("rename it"), "an @tessel mention is answered as a mention, not twice");
        assert_eq!((f.head.as_str(), f.number), ("tessel/t1-fix", 42));
    }

    #[test]
    fn what_was_passed_on_already_isn_t_passed_on_again() {
        let seen: HashSet<String> = ["review:R1", "review:R2", "comment:C3", "check:test:T1"].into_iter().map(String::from).collect();
        assert_eq!(digest(&pr(), &Value::Null, &seen, "u"), None);
        let mut conflicted = pr();
        conflicted["mergeable"] = json!("CONFLICTING");
        assert_eq!(digest(&conflicted, &Value::Null, &seen, "u").unwrap().ids, vec!["conflict"]);
    }
}
