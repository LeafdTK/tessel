use std::path::Path;
use std::time::Duration;
use tessel_proto::{BranchInfo, ErrorCode, PullInfo, RpcError, Starts};

use crate::worktree::{QUICK, git};

const NETWORK: Duration = Duration::from_secs(60);
const LOOK: Duration = Duration::from_secs(10);
const MOST_BRANCHES: usize = 1000;
const MOST_ASKED: &str = "100";

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub branch: String,
    pub track: Option<String>,
    pub push: (String, String),
    pub title: Option<String>,
}

async fn gh(dir: &Path, args: &[&str]) -> Result<serde_json::Value, String> {
    let mut cmd = tokio::process::Command::new("gh");
    cmd.args(args).current_dir(dir).env("GH_PROMPT_DISABLED", "1").stdin(std::process::Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(30), cmd.output()).await {
        Ok(Ok(o)) if o.status.success() => serde_json::from_slice(&o.stdout).map_err(|e| format!("gh's answer: {e}")),
        Ok(Ok(o)) => Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
        Ok(Err(e)) => Err(format!("couldn't run gh: {e}")),
        Err(_) => Err("gh took too long".into()),
    }
}

pub fn plainly(e: &str) -> String {
    if e.contains("couldn't run gh") {
        "Install the GitHub CLI (gh) to use pull requests and issues.".into()
    } else if ["gh auth login", "not logged", "Bad credentials", "HTTP 401"].iter().any(|w| e.contains(w)) {
        "Sign in to the GitHub CLI (gh auth login) to use pull requests and issues.".into()
    } else {
        let first = e.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("it didn't answer");
        format!("GitHub: {first}")
    }
}

fn ms(v: &serde_json::Value) -> u64 {
    v.as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|t| t.timestamp_millis().max(0) as u64).unwrap_or(0)
}

fn pull(v: &serde_json::Value) -> Option<PullInfo> {
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
    let fork = (v["isCrossRepository"].as_bool() == Some(true)).then(|| v["headRepositoryOwner"]["login"].as_str().unwrap_or_default().to_owned());
    Some(PullInfo {
        number: v["number"].as_u64()?,
        title: s("title"),
        url: s("url"),
        branch: s("headRefName"),
        base: s("baseRefName"),
        author: v["author"]["login"].as_str().unwrap_or_default().to_owned(),
        draft: v["isDraft"].as_bool().unwrap_or(false),
        edits_off: fork.is_some() && v["maintainerCanModify"].as_bool() == Some(false),
        fork,
        checked_out: None,
        updated_ms: ms(&v["updatedAt"]),
    })
}

async fn pulls(repo: &Path, slug: &str) -> Result<Vec<PullInfo>, String> {
    let fields = "number,title,url,headRefName,baseRefName,author,isDraft,isCrossRepository,headRepositoryOwner,maintainerCanModify,updatedAt";
    let v = gh(repo, &["pr", "list", "--repo", slug, "--state", "open", "--limit", MOST_ASKED, "--json", fields]).await?;
    Ok(v.as_array().into_iter().flatten().filter_map(pull).collect())
}

pub async fn remote_of(repo: &Path) -> Option<String> {
    if let Some((r, _)) = crate::ship::remote_main(repo).await {
        return Some(r);
    }
    let all = git(repo, &["remote"], QUICK).await.unwrap_or_default();
    all.lines().find(|r| *r == "origin").or(all.lines().next()).map(str::to_owned)
}

async fn branches(repo: &Path, remote: Option<&str>) -> (Vec<BranchInfo>, bool) {
    let default = match crate::ship::remote_main(repo).await {
        Some((_, b)) => b,
        None => crate::ship::main_branch(repo).await,
    };
    let theirs = remote.map(|r| format!("refs/remotes/{r}/"));
    let mut args = vec!["for-each-ref", "--sort=-committerdate", "--format=%(refname)%00%(committerdate:unix)%00%(worktreepath)%00%(authorname)%00%(symref)%00%(subject)", "refs/heads/"];
    args.extend(theirs.as_deref());
    let out = git(repo, &args, LOOK).await.unwrap_or_default();
    let mut all: Vec<BranchInfo> = Vec::new();
    let mut at = std::collections::HashMap::new();
    for line in out.lines() {
        let f: Vec<&str> = line.splitn(6, '\0').collect();
        let [refname, when, path, author, symref, subject] = f.as_slice() else { continue };
        if !symref.is_empty() {
            continue;
        }
        let (name, local) = match (refname.strip_prefix("refs/heads/"), theirs.as_deref().and_then(|t| refname.strip_prefix(t))) {
            (Some(n), _) => (n, true),
            (_, Some(n)) => (n, false),
            _ => continue,
        };
        let i = *at.entry(name.to_owned()).or_insert_with(|| {
            all.push(BranchInfo {
                name: name.to_owned(),
                default: name == default,
                updated_ms: when.parse::<u64>().unwrap_or(0) * 1000,
                author: (*author).to_owned(),
                subject: (*subject).to_owned(),
                ..Default::default()
            });
            all.len() - 1
        });
        if local {
            all[i].local = true;
            all[i].checked_out = Some((*path).to_owned()).filter(|p| !p.is_empty());
        } else {
            all[i].remote = remote.map(str::to_owned);
        }
    }
    let more = all.len() > MOST_BRANCHES;
    if more {
        let kept = all.iter().skip(MOST_BRANCHES).find(|b| b.default).cloned();
        all.truncate(MOST_BRANCHES);
        all.extend(kept);
    }
    (all, more)
}

pub async fn list(cwd: &Path) -> Result<Starts, String> {
    let top = git(cwd, &["rev-parse", "--show-toplevel"], QUICK).await.map_err(|_| format!("{} is not inside a git repository", cwd.display()))?;
    let repo = Path::new(&top);
    let remote = remote_of(repo).await;
    let slug = crate::issues::slug(repo).await;
    let fresh = async {
        if let Some(r) = remote.clone() {
            let at = repo.to_path_buf();
            let going = tokio::spawn(async move { git(&at, &["fetch", "--quiet", &r], NETWORK).await });
            let _ = tokio::time::timeout(LOOK, going).await;
        }
    };
    let asked = async {
        match &slug {
            Some(s) => Some(tokio::join!(pulls(repo, s), crate::issues::ask(repo, s, MOST_ASKED))),
            None => None,
        }
    };
    let ((), asked) = tokio::join!(fresh, asked);
    let (branches, more) = branches(repo, remote.as_deref()).await;
    let mut out = Starts { repo: top.clone(), branches, more, github: slug, ..Default::default() };
    let Some((prs, issues)) = asked else {
        out.note = Some("This repository isn't on GitHub.".into());
        return Ok(out);
    };
    match prs {
        Ok(prs) => out.prs = prs,
        Err(e) => out.note = Some(plainly(&e)),
    }
    match issues {
        Ok(issues) => out.issues = issues,
        Err(e) if e.contains("disabled issues") => {}
        Err(e) => out.note = out.note.or(Some(plainly(&e))),
    }
    for p in out.prs.iter_mut().filter(|p| p.fork.is_none()) {
        p.checked_out = out.branches.iter().find(|b| b.name == p.branch).and_then(|b| b.checked_out.clone());
    }
    Ok(out)
}

fn invalid(m: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::Invalid, m)
}

async fn has(repo: &Path, name: &str) -> bool {
    git(repo, &["show-ref", "--verify", "--quiet", name], QUICK).await.is_ok()
}

async fn sha(repo: &Path, name: &str) -> Option<String> {
    git(repo, &["rev-parse", "--verify", "--quiet", &format!("{name}^{{commit}}")], QUICK).await.ok()
}

async fn free(repo: &Path, branch: &str) -> Result<(), RpcError> {
    let out = git(repo, &["worktree", "list", "--porcelain"], QUICK).await.unwrap_or_default();
    let held = out.split("\n\n").find(|w| w.lines().any(|l| l.strip_prefix("branch refs/heads/") == Some(branch))).and_then(|w| w.lines().find_map(|l| l.strip_prefix("worktree ")));
    match held {
        Some(path) if Path::new(path).exists() => Err(RpcError::new(ErrorCode::Conflict, format!("{branch} is already checked out in {path}. Work on it there, or start from another branch."))),
        Some(_) => {
            let _ = git(repo, &["worktree", "prune"], QUICK).await;
            Ok(())
        }
        None => Ok(()),
    }
}

async fn catch_up(repo: &Path, branch: &str, to: &str, seen: Option<String>) -> bool {
    let local = format!("refs/heads/{branch}");
    let (Some(mine), Some(theirs)) = (sha(repo, &local).await, sha(repo, to).await) else { return false };
    let inside = |a: String, b: String| async move { git(repo, &["merge-base", "--is-ancestor", &a, &b], QUICK).await.is_ok() };
    if inside(theirs.clone(), mine.clone()).await {
        return true;
    }
    let nothing_own = inside(mine.clone(), theirs.clone()).await
        || git(repo, &["merge-base", "--fork-point", to, &local], QUICK).await.is_ok_and(|p| p == mine)
        || match seen {
            Some(s) => inside(mine.clone(), s).await,
            None => false,
        };
    nothing_own && git(repo, &["update-ref", &local, &theirs, &mine], QUICK).await.is_ok()
}

async fn config(repo: &Path, branch: &str, key: &str) -> Option<String> {
    git(repo, &["config", "--local", "--get", &format!("branch.{branch}.{key}")], QUICK).await.ok().filter(|v| !v.is_empty())
}

async fn set(repo: &Path, branch: &str, key: &str, value: &str) -> Result<(), String> {
    let name = format!("branch.{branch}.{key}");
    let mut last = String::new();
    for _ in 0..20 {
        match git(repo, &["config", "--local", &name, value], QUICK).await {
            Ok(_) => return Ok(()),
            Err(e) if e.contains("could not lock") => last = e,
            Err(e) => return Err(e),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(last)
}

async fn fetch(repo: &Path, remote: &str, refspec: &str) -> Result<(), String> {
    let mut said = Err(String::new());
    for _ in 0..4 {
        said = git(repo, &["fetch", "--quiet", remote, refspec], NETWORK).await.map(|_| ());
        if !said.as_ref().is_err_and(|e| e.contains("lock")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    said
}

pub async fn on_branch(repo: &Path, name: &str) -> Result<Found, RpcError> {
    let remote = remote_of(repo).await;
    let mut name = name.trim();
    if let Some(r) = &remote
        && !has(repo, &format!("refs/heads/{name}")).await
    {
        name = name.strip_prefix(r.as_str()).and_then(|n| n.strip_prefix('/')).unwrap_or(name);
    }
    if git(repo, &["check-ref-format", "--branch", name], QUICK).await.as_deref() != Ok(name) {
        return Err(invalid(format!("{name:?} isn't a branch name")));
    }
    free(repo, name).await?;
    let mut theirs = None;
    if let Some(r) = &remote {
        let _ = fetch(repo, r, &format!("+refs/heads/{name}:refs/remotes/{r}/{name}")).await;
        if has(repo, &format!("refs/remotes/{r}/{name}")).await {
            theirs = Some(format!("{r}/{name}"));
        }
    }
    let local = has(repo, &format!("refs/heads/{name}")).await;
    if !local && theirs.is_none() {
        return Err(RpcError::new(ErrorCode::NotFound, format!("There's no branch called {name}.")));
    }
    let head = format!("refs/heads/{name}");
    let mut push = (remote.unwrap_or_else(|| "origin".into()), head.clone());
    if local {
        if let Some(t) = &theirs {
            catch_up(repo, name, &format!("refs/remotes/{t}"), None).await;
        }
        match (config(repo, name, "remote").await, config(repo, name, "merge").await) {
            (Some(r), Some(m)) if m == head && r != "." => push.0 = r,
            (_, None) => {
                if let Some(t) = &theirs {
                    let _ = git(repo, &["branch", "--quiet", &format!("--set-upstream-to={t}"), name], QUICK).await;
                }
            }
            _ => {}
        }
    }
    Ok(Found { branch: name.to_owned(), track: theirs.filter(|_| !local), push, title: None })
}

pub async fn on_pull(repo: &Path, which: &str) -> Result<Found, RpcError> {
    let (named, n) = crate::issues::parse_ref(which).ok_or_else(|| invalid(format!("\"{which}\" isn't a pull request: give its number, like 42, or its link")))?;
    let slug = crate::issues::slug(repo).await.ok_or_else(|| invalid("This repository isn't on GitHub."))?;
    if let Some(other) = named.filter(|o| !o.eq_ignore_ascii_case(&slug)) {
        return Err(invalid(format!("#{n} is in {other}, and this repository is {slug}.")));
    }
    let fields = "number,title,state,headRefName,baseRefName,isCrossRepository,headRepository,headRepositoryOwner";
    let pr = gh(repo, &["pr", "view", &n.to_string(), "--repo", &slug, "--json", fields]).await.map_err(|e| invalid(plainly(&e)))?;
    if let Some(s) = pr["state"].as_str().filter(|s| *s != "OPEN") {
        return Err(invalid(format!("#{n} is {}.", s.to_lowercase())));
    }
    let head = pr["headRefName"].as_str().filter(|h| !h.is_empty()).ok_or_else(|| invalid(format!("GitHub didn't say which branch #{n} is on.")))?;
    let title = pr["title"].as_str().map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    let remote = crate::ship::home(repo).await.remote;
    let apart = |b: &str| RpcError::new(ErrorCode::Conflict, format!("Your own copy of {b} and #{n} have each moved on. Bring them together first, then start again."));
    let lost = |e: String| invalid(format!("Couldn't fetch #{n}: {}", e.lines().last().unwrap_or_default()));

    if pr["isCrossRepository"].as_bool() != Some(true) {
        if git(repo, &["check-ref-format", "--branch", head], QUICK).await.as_deref() != Ok(head) {
            return Err(invalid(format!("{head:?} isn't a branch name")));
        }
        free(repo, head).await?;
        let theirs = format!("refs/remotes/{remote}/{head}");
        fetch(repo, &remote, &format!("+refs/heads/{head}:{theirs}")).await.map_err(lost)?;
        let local = has(repo, &format!("refs/heads/{head}")).await;
        let track = format!("{remote}/{head}");
        if local {
            if !catch_up(repo, head, &theirs, None).await {
                return Err(apart(head));
            }
            git(repo, &["branch", "--quiet", &format!("--set-upstream-to={track}"), head], QUICK).await.map_err(invalid)?;
        }
        return Ok(Found { branch: head.to_owned(), track: (!local).then_some(track), push: (remote, format!("refs/heads/{head}")), title });
    }

    let (Some(owner), Some(name)) = (pr["headRepositoryOwner"]["login"].as_str().filter(|s| !s.is_empty()), pr["headRepository"]["name"].as_str().filter(|s| !s.is_empty())) else {
        return Err(invalid(format!("The fork #{n} came from is gone, so nothing can be pushed to it.")));
    };
    let ours = git(repo, &["remote", "get-url", &remote], QUICK).await.map_err(invalid)?;
    let fork = ours.replacen(&slug, &format!("{owner}/{name}"), 1);
    let to = format!("refs/heads/{head}");
    let pulled = format!("refs/tessel/pr/{n}");
    let seen = sha(repo, &pulled).await;
    fetch(repo, &remote, &format!("+refs/pull/{n}/head:{pulled}")).await.map_err(lost)?;
    let main = crate::ship::main_branch(repo).await;
    let mut branch = None;
    for b in [head.to_owned(), format!("{owner}/{head}")] {
        if git(repo, &["check-ref-format", "--branch", &b], QUICK).await.as_deref() != Ok(b.as_str()) || pr["baseRefName"].as_str() == Some(b.as_str()) || b == main {
            continue;
        }
        if !has(repo, &format!("refs/heads/{b}")).await {
            branch = Some((b, false));
            break;
        }
        if config(repo, &b, "remote").await.as_deref() == Some(fork.as_str()) && config(repo, &b, "merge").await.as_deref() == Some(to.as_str()) {
            branch = Some((b, true));
            break;
        }
    }
    let Some((branch, there)) = branch else {
        return Err(RpcError::new(ErrorCode::Conflict, format!("There's already a branch called {owner}/{head} here that isn't #{n}'s.")));
    };
    if there {
        free(repo, &branch).await?;
        if !catch_up(repo, &branch, &pulled, seen).await {
            return Err(apart(&branch));
        }
    } else {
        git(repo, &["branch", "--quiet", "--no-track", &branch, &pulled], QUICK).await.map_err(invalid)?;
    }
    for (key, value) in [("remote", &fork), ("pushRemote", &fork), ("merge", &to)] {
        set(repo, &branch, key, value).await.map_err(invalid)?;
    }
    Ok(Found { branch, track: None, push: (fork, to), title })
}

const PUSH: &str = "tessel-push";
const ISSUE: &str = "tessel-issue";

pub async fn mark(repo: &Path, found: &Found) -> Result<(), String> {
    let made_here = found.branch.starts_with("tessel/") && has(repo, &crate::worktree::base_ref(&found.branch)).await;
    if made_here {
        return Ok(());
    }
    set(repo, &found.branch, PUSH, &format!("{} {}", found.push.0, found.push.1)).await
}

pub async fn pushes_to(dir: &Path, branch: &str) -> Option<(String, String)> {
    let v = config(dir, branch, PUSH).await?;
    v.rsplit_once(' ').map(|(r, b)| (r.to_owned(), b.to_owned()))
}

pub async fn tracks_something(dir: &Path, branch: &str) -> bool {
    config(dir, branch, "merge").await.is_some()
}

pub async fn for_issue(repo: &Path, branch: &str, url: &str) -> Result<(), String> {
    set(repo, branch, ISSUE, url).await
}

pub async fn closes(dir: &Path, root: &Path, branch: &str) -> Option<u64> {
    let url = config(dir, branch, ISSUE).await?;
    crate::issues::closes(root, &url).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_local_copy_follows_a_rewritten_branch_only_when_it_has_nothing_of_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        let (bare, src, other) = (tmp.path().join("o.git"), tmp.path().join("r"), tmp.path().join("other"));
        let run = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"]).args(args).output().unwrap();
            assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        run(tmp.path(), &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
        run(tmp.path(), &["clone", "-q", bare.to_str().unwrap(), other.to_str().unwrap()]);
        run(&other, &["commit", "-q", "--allow-empty", "-m", "one"]);
        run(&other, &["push", "-q", "origin", "HEAD:main"]);
        run(&other, &["checkout", "-q", "-b", "work"]);
        run(&other, &["commit", "-q", "--allow-empty", "-m", "first try"]);
        run(&other, &["push", "-q", "origin", "work"]);
        run(tmp.path(), &["clone", "-q", bare.to_str().unwrap(), src.to_str().unwrap()]);
        run(&src, &["branch", "-q", "--track", "work", "origin/work"]);
        let rewrite = |m: &str| {
            run(&other, &["commit", "-q", "--amend", "--allow-empty", "-m", m]);
            run(&other, &["push", "-q", "--force", "origin", "work"]);
            run(&other, &["rev-parse", "HEAD"])
        };

        let second = rewrite("second try");
        let found = on_branch(&src, "work").await.unwrap();
        assert_eq!((found.branch.as_str(), found.track), ("work", None));
        assert_eq!(run(&src, &["rev-parse", "work"]), second, "nothing of its own: it's theirs as it is now");

        run(&src, &["checkout", "-q", "work"]);
        run(&src, &["commit", "-q", "--allow-empty", "-m", "mine"]);
        let mine = run(&src, &["rev-parse", "HEAD"]);
        run(&src, &["checkout", "-q", "main"]);
        rewrite("third try");
        on_branch(&src, "work").await.unwrap();
        assert_eq!(run(&src, &["rev-parse", "work"]), mine, "work that's only here is never moved off its branch");
        assert!(!catch_up(&src, "work", "refs/remotes/origin/work", None).await);
    }

    #[test]
    fn what_gh_says_is_put_plainly() {
        assert!(plainly("couldn't run gh: No such file").starts_with("Install the GitHub CLI"));
        assert!(plainly("To get started with GitHub CLI, please run:  gh auth login\nAlternatively").starts_with("Sign in to the GitHub CLI"));
        assert_eq!(plainly("\nGraphQL: Could not resolve to a PullRequest\nmore"), "GitHub: GraphQL: Could not resolve to a PullRequest");
    }
}
