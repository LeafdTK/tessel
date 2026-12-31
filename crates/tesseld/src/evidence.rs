use std::path::Path;
use tessel_proto::proof::{Proof, Severity};
use tessel_proto::task::Task;

pub const BRANCH: &str = "tessel-evidence";

async fn git(dir: &Path, index: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C").arg(dir).args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
    if let Some(i) = index {
        cmd.env("GIT_INDEX_FILE", i);
    }
    let out = cmd.output().await.map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn slug(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '-' }).collect()
}

pub async fn publish(root: &Path, web: &str, task: &str, shots: &[String]) -> Vec<(String, String)> {
    let Some((remote, _)) = crate::ship::remote_main(root).await else { return Vec::new() };
    let files: Vec<&Path> = shots.iter().map(Path::new).filter(|p| p.is_file()).collect();
    if files.is_empty() {
        return Vec::new();
    }
    for _ in 0..2 {
        let _ = git(root, None, &["fetch", "-q", &remote, &format!("+refs/heads/{BRANCH}:refs/remotes/{remote}/{BRANCH}")]).await;
        let parent = git(root, None, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{remote}/{BRANCH}")]).await.ok();
        let index = std::env::temp_dir().join(format!("tessel-evidence-{}", uuid::Uuid::new_v4().simple()));
        let placed = place(root, &index, parent.as_deref(), task, &files, web, &remote).await;
        let _ = std::fs::remove_file(&index);
        match placed {
            Some(placed) => return placed,
            None => continue,
        }
    }
    Vec::new()
}

async fn place(root: &Path, index: &Path, parent: Option<&str>, task: &str, files: &[&Path], web: &str, remote: &str) -> Option<Vec<(String, String)>> {
    if let Some(p) = parent {
        git(root, Some(index), &["read-tree", p]).await.ok()?;
    }
    let mut placed = Vec::new();
    for (n, f) in files.iter().enumerate() {
        let name = format!("{}-{}", n + 1, slug(&f.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "shot.png".into())));
        let path = format!("evidence/{task}/{name}");
        let Ok(blob) = git(root, None, &["hash-object", "-w", &f.to_string_lossy()]).await else { continue };
        if git(root, Some(index), &["update-index", "--add", "--cacheinfo", &format!("100644,{blob},{path}")]).await.is_ok() {
            placed.push((name, format!("{web}/blob/{BRANCH}/{path}?raw=true")));
        }
    }
    let tree = git(root, Some(index), &["write-tree"]).await.ok()?;
    let message = format!("chore: evidence for {task}");
    let mut args = vec!["commit-tree", tree.as_str(), "-m", message.as_str()];
    if let Some(p) = parent {
        args.extend(["-p", p]);
    }
    let commit = git(root, None, &args).await.ok()?;
    git(root, None, &["push", "-q", remote, &format!("{commit}:refs/heads/{BRANCH}")]).await.ok()?;
    Some(placed)
}

pub fn root_cause(said: &str) -> Option<String> {
    said.lines().rev().find_map(|l| l.trim().trim_start_matches(['*', '-', ' ']).strip_prefix("Root cause:").map(|r| r.trim().trim_matches('*').trim().to_owned())).filter(|r| !r.is_empty())
}

pub fn tidy_format(format: &str) -> String {
    let format = format.trim();
    if format == tessel_proto::PR_FORMAT { String::new() } else { format.to_owned() }
}

pub fn format_for(root: &Path, ours: &str) -> String {
    let theirs = std::fs::read_to_string(root.join(".tessel/pull_request.md")).ok().filter(|f| !f.trim().is_empty());
    theirs.or_else(|| Some(ours.to_owned()).filter(|f| !f.trim().is_empty())).unwrap_or_else(|| tessel_proto::PR_FORMAT.to_owned())
}

fn heading(line: &str) -> Option<usize> {
    let level = line.chars().take_while(|c| *c == '#').count();
    ((1..=6).contains(&level) && line[level..].starts_with(' ')).then_some(level)
}

fn put_in(line: &str, parts: &[(&str, String)]) -> (String, bool, bool) {
    let (mut out, mut rest) = (String::new(), line);
    let (mut asked, mut got) = (false, false);
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match parts.iter().find(|(name, _)| rest[1..].strip_prefix(name).is_some_and(|r| r.starts_with('}'))) {
            Some((name, value)) => {
                asked = true;
                got |= !value.is_empty();
                out.push_str(value);
                rest = &rest[name.len() + 2..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    (out, asked, got)
}

fn filled(format: &str, parts: &[(&str, String)]) -> String {
    let mut out: Vec<(String, bool)> = Vec::new();
    for line in format.trim().lines() {
        let (said, asked, got) = put_in(line, parts);
        out.push((said, asked && !got));
    }
    let blank = |l: &(String, bool)| l.1 || l.0.trim().is_empty();
    let bare = |i: usize| {
        let Some(level) = heading(&out[i].0) else { return false };
        let under = out[i + 1..].iter().take_while(|l| heading(&l.0).is_none_or(|n| n > level));
        let mut lost = false;
        for l in under {
            lost |= l.1;
            if !blank(l) && heading(&l.0).is_none() {
                return false;
            }
        }
        lost
    };
    let mut text = String::new();
    for (i, l) in out.iter().enumerate() {
        if l.1 || bare(i) || (l.0.trim().is_empty() && (text.is_empty() || text.ends_with("\n\n"))) {
            continue;
        }
        text.push_str(&l.0);
        text.push('\n');
    }
    text.trim().to_owned()
}

pub fn body(format: &str, t: &Task, proof: Option<&Proof>, shots: &[(String, String)], rounds: u32) -> String {
    let said = t.summary.as_deref().unwrap_or_default();
    let told = said.lines().filter(|l| root_cause(l).is_none() && crate::proof::pages_said(l).is_empty()).collect::<Vec<_>>().join("\n").trim().to_owned();
    let pictures = shots.iter().map(|(name, url)| format!("![{name}]({url})")).collect::<Vec<_>>();
    let (mut checks, mut open) = (Vec::new(), Vec::new());
    if let Some(p) = proof {
        for v in &p.verify {
            if let Some(why) = v.not_needed() {
                checks.push(format!("- ➖ `{}` not run in full: {why}", v.command));
                continue;
            }
            checks.push(format!("- {} `{}` ({:.0}s)", if v.ok { "✅" } else { "❌" }, v.command, v.ms as f64 / 1000.0));
        }
        for tr in &p.tried {
            let how = if tr.how.is_some() { format!(" ({})", tr.word()) } else { String::new() };
            checks.push(format!("- {} tried like a user: {}{how}", if tr.ok { "✅" } else if tr.broken { "❔" } else { "❌" }, tr.title));
        }
        for f in p.standing().filter(|f| f.severity != Severity::Note) {
            let at = f.file.as_deref().map(|f| format!(" `{f}`")).unwrap_or_default();
            open.push(format!("- {}{at}: {}", f.title, f.why.lines().next().unwrap_or_default()));
        }
    }
    let spent = t.proof_cost_usd + proof.map_or(0.0, |p| p.cost_usd);
    let mut cost = Vec::new();
    if rounds > 0 {
        cost.push(format!("{rounds} review round{}", if rounds == 1 { "" } else { "s" }));
    }
    if spent >= 0.005 {
        cost.push(format!("${spent:.2} to check"));
    }
    let parts = [
        ("title", t.title.clone()),
        ("summary", told.clone()),
        ("root_cause", root_cause(said).unwrap_or_default()),
        ("screenshots", pictures.join("\n")),
        ("checks", checks.join("\n")),
        ("open", open.join("\n")),
        ("review", t.review.as_deref().unwrap_or_default().trim().to_owned()),
        ("cost", cost.join(" · ")),
    ];
    let text = filled(format, &parts);
    if format.contains("{summary}") || told.is_empty() { text } else { format!("{told}\n\n{text}").trim().to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessel_proto::proof::{Finding, Verified};

    #[test]
    fn the_root_cause_is_found_at_the_end_of_what_the_agent_said() {
        assert_eq!(root_cause("Fixed it.\n\n**Root cause:** the cache never expired.").as_deref(), Some("the cache never expired."));
        assert_eq!(root_cause("- Root cause: busybox find has no -uid").as_deref(), Some("busybox find has no -uid"));
        assert_eq!(root_cause("No cause here."), None);
    }

    #[test]
    fn a_pull_request_says_why_how_it_was_checked_and_shows_it_working() {
        let mut t: Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "Status page", "spec": "", "repo": "/r", "state": "landing", "created_ms": 0, "updated_ms": 0})).unwrap();
        t.summary = Some("Renders once per page, shared by every viewer.\nRoot cause: each viewer started its own build.".into());
        t.review = Some("Fixes the cause and the load test shows it.".into());
        t.proof_cost_usd = 0.5;
        let proof = Proof {
            verify: vec![Verified { command: "pnpm test".into(), ok: true, output: String::new(), ms: 12_000, rule: None }],
            findings: vec![Finding { lens: "scope".into(), rule: None, file: Some("a.ts".into()), line: None, severity: Severity::Warn, title: "Renames a helper".into(), why: "not needed".into(), confirmed: None }],
            cost_usd: 0.25,
            ..Default::default()
        };
        let b = body(tessel_proto::PR_FORMAT, &t, Some(&proof), &[("1-status.png".into(), "https://github.com/o/r/blob/tessel-evidence/evidence/t1/1-status.png?raw=true".into())], 2);
        assert!(b.starts_with("Renders once per page, shared by every viewer.\n\n**Root cause:** each viewer started its own build."), "what it did comes first, then why it broke: {b}");
        assert!(!b.contains("Root cause: each"), "the cause is said once");
        assert!(b.find("### Screenshots").unwrap() < b.find("### Checks").unwrap(), "what it looks like before how it was checked");
        assert!(b.contains("- ✅ `pnpm test` (12s)"));
        assert!(b.contains("### Still open from review\n- Renames a helper `a.ts`: not needed"));
        assert!(b.contains("### Review\nFixes the cause"));
        assert!(b.contains("![1-status.png](https://github.com/o/r/blob/tessel-evidence/evidence/t1/1-status.png?raw=true)"));
        assert!(b.ends_with("2 review rounds · $0.75 to check</sub>"));
    }

    #[test]
    fn a_description_keeps_what_was_said_and_leaves_tessel_s_own_lines_out() {
        let mut t: Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "Notes", "spec": "", "repo": "/r", "state": "landing", "created_ms": 0, "updated_ms": 0})).unwrap();
        t.summary = Some("Deployments get editable notes.\n\nHow to try it: open a deployment's settings and type in Notes.\nPages: /projects/demo/settings".into());
        let b = body(tessel_proto::PR_FORMAT, &t, None, &[], 0);
        assert!(b.starts_with("Deployments get editable notes.\n\nHow to try it: open a deployment's settings and type in Notes."));
        assert!(!b.contains("Pages:"), "the page list is for tessel, not the reader");
        assert!(!b.contains("### Screenshots"), "no empty section when nothing was shot");
    }

    #[test]
    fn a_format_of_your_own_is_filled_in_and_its_empty_parts_go() {
        let mut t: Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "Notes", "spec": "", "repo": "/r", "state": "landing", "created_ms": 0, "updated_ms": 0})).unwrap();
        t.summary = Some("Deployments get notes, written as {review} in the api.".into());
        let shots = [("1-notes.png".to_owned(), "https://x/1".to_owned()), ("2-phone.png".to_owned(), "https://x/2".to_owned())];
        let format = "# {title}\n\n## Why\n{summary}\n\n## Looks\n{screenshots}\n\n## Proof\n### Ran\n{checks}\n### Said\n{review}\n\n## Before merging\n- [ ] Tried it, {name}\n\n## Left for you\n";
        let b = body(format, &t, None, &shots, 0);
        assert_eq!(b, "# Notes\n\n## Why\nDeployments get notes, written as {review} in the api.\n\n## Looks\n![1-notes.png](https://x/1)\n![2-phone.png](https://x/2)\n\n## Before merging\n- [ ] Tried it, {name}\n\n## Left for you");
        assert_eq!(body("## Looks\n{screenshots}", &t, None, &shots[..1], 0), "Deployments get notes, written as {review} in the api.\n\n## Looks\n![1-notes.png](https://x/1)", "what changed is always said");
        assert!(!body(tessel_proto::PR_FORMAT, &t, None, &[], 0).contains("<sub>"), "nothing spent, nothing said about it");
    }

    #[test]
    fn a_repository_s_own_format_wins_over_yours_and_yours_over_tessel_s() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(format_for(root.path(), " "), tessel_proto::PR_FORMAT);
        assert_eq!(format_for(root.path(), "mine {summary}"), "mine {summary}");
        std::fs::create_dir(root.path().join(".tessel")).unwrap();
        std::fs::write(root.path().join(".tessel/pull_request.md"), "theirs {summary}\n").unwrap();
        assert_eq!(format_for(root.path(), "mine {summary}"), "theirs {summary}\n");
        assert_eq!(tidy_format(&format!("{}\n", tessel_proto::PR_FORMAT)), "", "tessel's own is kept as none, so it follows tessel's");
    }

    #[tokio::test]
    async fn screenshots_go_on_their_own_branch_without_touching_any_checkout() {
        let base = tempfile::tempdir().unwrap();
        let (bare, root) = (base.path().join("o.git"), base.path().join("root"));
        let sh = |dir: &Path, args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir).args(args).status().unwrap().success(), "{args:?}");
        sh(base.path(), &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
        sh(base.path(), &["clone", "-q", bare.to_str().unwrap(), root.to_str().unwrap()]);
        for args in [&["config", "user.name", "t"][..], &["config", "user.email", "t@example.invalid"]] {
            sh(&root, args);
        }
        std::fs::write(root.join("a.txt"), "a\n").unwrap();
        sh(&root, &["add", "-A"]);
        sh(&root, &["commit", "-q", "-m", "feat: start"]);
        sh(&root, &["push", "-q", "origin", "main"]);
        sh(&root, &["fetch", "-q", "origin"]);
        let (one, two) = (base.path().join("cart page.png"), base.path().join("gone.png"));
        std::fs::write(&one, b"png").unwrap();
        let placed = publish(&root, "https://github.com/o/r", "t1", &[one.to_string_lossy().into_owned(), two.to_string_lossy().into_owned()]).await;
        assert_eq!(placed, vec![("1-cart-page.png".to_owned(), "https://github.com/o/r/blob/tessel-evidence/evidence/t1/1-cart-page.png?raw=true".to_owned())]);
        let again = publish(&root, "https://github.com/o/r", "t2", &[one.to_string_lossy().into_owned()]).await;
        assert_eq!(again.len(), 1);
        let listed = std::process::Command::new("git").arg("-C").arg(&bare).args(["ls-tree", "-r", "--name-only", BRANCH]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&listed.stdout), "evidence/t1/1-cart-page.png\nevidence/t2/1-cart-page.png\n", "each task's shots are added, none replaced");
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "a\n");
        let status = std::process::Command::new("git").arg("-C").arg(&root).args(["status", "--porcelain"]).output().unwrap();
        assert!(status.stdout.is_empty(), "the checkout is untouched");
    }
}
