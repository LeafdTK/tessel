use std::path::Path;
use std::sync::Arc;
use tessel_agent::Backend;
use tessel_proto::ShipStep;

use crate::board::Land;
use crate::ship::git;

#[derive(Clone, Debug, PartialEq)]
pub enum Landed {
    Merged { sha: String, said: String },
    Opened { url: String, said: String },
    Kept { branch: String, said: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stuck {
    Conflict(Vec<String>),
    Checks(String),
    Nothing,
    Changed,
    Moved(String),
    Blocked(String),
    Other(String),
}

const MOST_OWN: u64 = 100;
const MOST_TRIES: usize = 5;

const LITTER: [&str; 8] = [":(exclude,glob)**/__pycache__/**", ":(exclude,glob)**/*.pyc", ":(exclude,glob)**/node_modules/**", ":(exclude,glob)**/.DS_Store", ":(exclude,glob)**/.pytest_cache/**", ":(exclude,glob)**/.mypy_cache/**", ":(exclude,glob)**/.ruff_cache/**", ":(exclude,glob)**/.tessel/settings.local.toml"];

fn typed(subject: &str) -> bool {
    regex::Regex::new(r"^[a-z]+(\([^)]*\))?!?: \S").is_ok_and(|re| re.is_match(subject)) && subject.chars().count() <= 72
}

pub(crate) async fn subject(backend: &Arc<dyn Backend>, ws: &Path, main: &str, title: &str) -> String {
    let subjects = git(ws, &["log", "--format=%s", &format!("{main}..HEAD")]).await.unwrap_or_default();
    let mine: Vec<&str> = subjects.lines().filter(|l| !l.trim().is_empty()).collect();
    if let [one] = mine.as_slice()
        && typed(one)
    {
        return (*one).to_owned();
    }
    let stat = git(ws, &["diff", "--stat", &format!("{main}...HEAD")]).await.unwrap_or_default();
    let prompt = format!(
        "Write one git commit subject for this whole change, in the style of these recent ones:\n{}\n\nThe task: {title}\nIts commits: {}\nFiles:\n{stat}\n\nAnswer with the subject only: lowercase after a type prefix like feat:, fix: or chore:, under 60 characters, no period.",
        git(ws, &["log", "--format=%s", "-n", "8", main]).await.unwrap_or_default(),
        mine.join("; ")
    );
    match backend.one_shot(prompt, "haiku").await {
        Ok(m) => m.lines().find(|l| !l.trim().is_empty()).unwrap_or(title).trim().trim_matches(['"', '`', '\'']).to_owned(),
        Err(_) => title.to_owned(),
    }
}

async fn checked_out_in(root: &Path, branch: &str) -> Option<std::path::PathBuf> {
    let list = git(root, &["worktree", "list", "--porcelain"]).await.ok()?;
    let mut path = None;
    for line in list.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            path = Some(std::path::PathBuf::from(p));
        } else if line.strip_prefix("branch refs/heads/") == Some(branch) {
            return path;
        }
    }
    None
}

fn saved_ref(branch: &str) -> String {
    format!("refs/tessel/landing/{branch}")
}

fn squashed_ref(branch: &str) -> String {
    format!("refs/tessel/squashed/{branch}")
}

pub async fn land(backend: Arc<dyn Backend>, ws: &Path, root: &Path, title: &str, verify: &[String], mode: Land, pr: Option<&str>, issue: Option<&str>, concerns: Option<&str>, evidence: Option<&str>) -> Result<Landed, Stuck> {
    land_proven(backend, ws, root, title, verify, mode, pr, issue, concerns, evidence, &[], None, &|_| {}).await
}

#[allow(clippy::too_many_arguments)]
pub async fn land_proven(backend: Arc<dyn Backend>, ws: &Path, root: &Path, title: &str, verify: &[String], mode: Land, pr: Option<&str>, issue: Option<&str>, concerns: Option<&str>, evidence: Option<&str>, proven: &[String], helpers: Option<&crate::split::Helpers>, tell: Tell<'_>) -> Result<Landed, Stuck> {
    let mut slow: Vec<String> = Vec::new();
    let mut tries = 0;
    let result = loop {
        tries += 1;
        match land_once(backend.clone(), ws, root, title, verify, mode.clone(), pr, issue, concerns, evidence, proven, &mut slow, helpers, tell).await {
            Err(Stuck::Moved(_)) if tries < MOST_TRIES => {}
            Err(Stuck::Moved(what)) => break Err(Stuck::Other(what)),
            done => break done,
        }
    };
    if result.is_ok()
        && let Ok(branch) = git(ws, &["rev-parse", "--abbrev-ref", "HEAD"]).await
    {
        let _ = git(ws, &["update-ref", "-d", &saved_ref(branch.trim())]).await;
        if !matches!(result, Ok(Landed::Merged { .. })) {
            let _ = git(ws, &["update-ref", "-d", &squashed_ref(branch.trim())]).await;
        }
    }
    result
}

#[derive(Debug, PartialEq)]
pub enum Fresh {
    Same,
    Moved,
    Conflict(Vec<String>),
}

pub async fn freshen(ws: &Path, root: &Path, mode: &Land) -> Fresh {
    freshened(ws, root, mode, false).await.unwrap_or(Fresh::Same)
}

pub async fn step_off(ws: &Path, root: &Path, mode: &Land, at: &str) -> Fresh {
    let fresh = freshened(ws, root, mode, true).await.unwrap_or(Fresh::Same);
    let sha = async |r: String| git(ws, &["rev-parse", "--verify", "--quiet", &r]).await.map(|s| s.trim().to_owned()).ok();
    let branch = git(ws, &["rev-parse", "--abbrev-ref", "HEAD"]).await.unwrap_or_default().trim().to_owned();
    let still = sha(crate::worktree::base_ref(&branch)).await == sha(format!("{at}^{{commit}}")).await;
    match fresh {
        Fresh::Same | Fresh::Moved if still => Fresh::Conflict(Vec::new()),
        fresh => fresh,
    }
}

pub fn step_off_prompt(onto: &str, on: &tessel_proto::task::Stands, files: &[String]) -> String {
    let clash = if files.is_empty() { String::new() } else { format!(" It conflicts in: {}.", files.join(", ")) };
    format!(
        "You started from “{}” before it had landed. It's finished now, so your work has to sit on the final version before it's checked.{clash} Commit anything loose, then run `git fetch origin` and `git rebase --onto origin/{onto} {}`: that moves only your own commits. Resolve conflicts keeping what both sides meant, and where “{}” changed since, follow its final version. Change nothing else, then stop. Run only the tests for the files you resolved; the whole list runs when you stop.",
        on.title, on.at, on.title
    )
}

async fn freshened(ws: &Path, root: &Path, mode: &Land, standing: bool) -> Result<Fresh, String> {
    if *mode == Land::Keep || !git(ws, &["status", "--porcelain", "--untracked-files=no"]).await?.trim().is_empty() {
        return Ok(Fresh::Same);
    }
    let up = crate::ship::remote_main(root).await;
    if let Some((remote, _)) = &up {
        git(ws, &["fetch", "--quiet", remote]).await?;
    }
    let main = crate::ship::main_branch(ws).await;
    let wanted = match mode {
        Land::Branch(b) => b.clone(),
        _ => main.clone(),
    };
    let candidates = match &up {
        Some((r, m)) => vec![format!("refs/remotes/{r}/{wanted}"), format!("refs/remotes/{r}/{m}")],
        None => vec![format!("refs/heads/{wanted}")],
    };
    let mut onto = None;
    for c in candidates {
        if let Ok(sha) = git(ws, &["rev-parse", "--verify", "--quiet", &c]).await {
            onto = Some(sha.trim().to_owned());
            break;
        }
    }
    let Some(onto) = onto else { return Ok(Fresh::Same) };
    let branch = git(ws, &["rev-parse", "--abbrev-ref", "HEAD"]).await?.trim().to_owned();
    let base = crate::worktree::base_ref(&branch);
    let holds = async |a: &str| git(ws, &["merge-base", "--is-ancestor", a, "HEAD"]).await.is_ok();
    let on_theirs = standing && holds(&base).await && git(ws, &["rev-list", "--count", "--merges", &format!("{base}..HEAD")]).await?.trim() == "0";
    if !on_theirs && holds(&onto).await {
        return on_top(ws, &branch, &base, &onto, standing).await;
    }
    let started = match git(ws, &["rev-parse", "--verify", "--quiet", &base]).await {
        Ok(b) => b.trim().to_owned(),
        Err(_) => crate::proof::base_of(ws, &main).await.ok_or("it has no base")?.trim().to_owned(),
    };
    let mut list = vec!["rev-list", "--reverse", "--no-merges", "HEAD", "--not", &onto, &started];
    let local = format!("refs/heads/{main}");
    if up.is_some() && git(ws, &["rev-parse", "--verify", "--quiet", &local]).await.is_ok() {
        list.push(&local);
    }
    let own: Vec<String> = git(ws, &list).await?.lines().map(str::to_owned).filter(|l| !l.is_empty()).collect();
    if (own.is_empty() && !standing) || own.len() as u64 > MOST_OWN {
        return Ok(Fresh::Same);
    }
    let before = git(ws, &["rev-parse", "HEAD"]).await?.trim().to_owned();
    git(ws, &["update-ref", &saved_ref(&branch), &before]).await?;
    git(ws, &["reset", "-q", "--hard", &onto]).await?;
    let mut pick = vec!["cherry-pick", "--allow-empty", "--keep-redundant-commits"];
    pick.extend(own.iter().map(String::as_str));
    if !own.is_empty() && git(ws, &pick).await.is_err() {
        let files: Vec<String> = git(ws, &["diff", "--name-only", "--diff-filter=U"]).await.unwrap_or_default().lines().map(str::to_owned).collect();
        let _ = git(ws, &["cherry-pick", "--abort"]).await;
        git(ws, &["reset", "-q", "--hard", &before]).await?;
        return Ok(if files.is_empty() { Fresh::Same } else { Fresh::Conflict(files) });
    }
    git(ws, &["update-ref", &base, &onto]).await?;
    Ok(Fresh::Moved)
}

async fn on_top(ws: &Path, branch: &str, base: &str, onto: &str, standing: bool) -> Result<Fresh, String> {
    let started = git(ws, &["rev-parse", "--verify", "--quiet", base]).await.unwrap_or_default().trim().to_owned();
    if started.is_empty() && crate::proof::base_of(ws, &crate::ship::main_branch(ws).await).await.is_some_and(|b| b.trim() == onto) {
        return Ok(Fresh::Same);
    }
    if started == onto || (!standing && !started.is_empty() && git(ws, &["merge-base", "--is-ancestor", &started, onto]).await.is_err()) {
        return Ok(Fresh::Same);
    }
    let since = format!("{onto}..HEAD");
    if git(ws, &["rev-list", "--count", "--merges", &since]).await?.trim() != "0" {
        let own = git(ws, &["log", "--no-merges", "--reverse", "--format=%s", &since]).await?;
        let subject = own.lines().next().unwrap_or("chore: merge").to_owned();
        let before = git(ws, &["rev-parse", "HEAD"]).await?.trim().to_owned();
        git(ws, &["update-ref", &saved_ref(branch), &before]).await?;
        git(ws, &["reset", "-q", "--soft", onto]).await?;
        if git(ws, &["diff", "--cached", "--quiet"]).await.is_err()
            && let Err(e) = git(ws, &["commit", "-q", "-m", &subject]).await
        {
            git(ws, &["reset", "-q", "--soft", &before]).await?;
            return Err(e);
        }
    }
    git(ws, &["update-ref", base, onto]).await?;
    Ok(Fresh::Moved)
}

pub fn conflict_prompt(root: &Path, onto: &str, files: &[String], approved: bool) -> String {
    let how = if crate::board::git(root, &["remote"]).is_some_and(|r| r.is_empty()) { format!("`git rebase {onto}`") } else { format!("`git fetch origin` and `git rebase origin/{onto}`") };
    format!(
        "{}, but others landed on {onto} meanwhile and it conflicts in: {}. Run {how}, resolve those files keeping what both sides meant, commit, then stop. Change nothing else{} Run only the tests for the files you resolved; the whole list runs when you stop.",
        if approved { "This was approved" } else { "Your work is about to be checked" },
        files.join(", "),
        if approved { ": then only the conflict is looked at again." } else { "." }
    )
}

pub enum Step {
    Checking,
    Checked,
    Flaky(String),
}

pub fn with_installs(verify: &[String], due: &[String]) -> Vec<String> {
    verify.iter().filter(|c| crate::surely::installs(c) && !due.contains(c)).chain(due).cloned().collect()
}

pub type Tell<'a> = &'a (dyn Fn(Step) + Send + Sync);

async fn checked(ws: &Path, root: &Path, command: &str, verify: &[String], onto: &str, first: Option<(tessel_proto::proof::Verified, String)>, tell: Tell<'_>) -> Result<tessel_proto::proof::Verified, Stuck> {
    let changed: Vec<String> = git(ws, &["diff", "--name-only", onto, "HEAD"]).await.unwrap_or_default().lines().map(str::to_owned).collect();
    tell(Step::Checking);
    let against = crate::surely::Against { root, base: onto, verify };
    let v = match first {
        Some(first) => crate::surely::after(ws, command, first, true, Some(&against), &changed).await,
        None => crate::surely::run(ws, command, Some(&against), &changed).await,
    };
    tell(Step::Checked);
    if !v.ok {
        return Err(Stuck::Checks(format!("{command}\n{}", v.output)));
    }
    if v.output.starts_with(tessel_proto::proof::FLAKY) {
        tell(Step::Flaky(v.output.clone()));
    }
    Ok(v)
}

#[allow(clippy::too_many_arguments)]
async fn land_once(backend: Arc<dyn Backend>, ws: &Path, root: &Path, title: &str, verify: &[String], mode: Land, pr: Option<&str>, issue: Option<&str>, concerns: Option<&str>, evidence: Option<&str>, proven: &[String], slow: &mut Vec<String>, helpers: Option<&crate::split::Helpers>, tell: Tell<'_>) -> Result<Landed, Stuck> {
    let into = match &mode {
        Land::Branch(b) if concerns.is_some() => Some(b.clone()),
        _ => None,
    };
    let mode = if concerns.is_some() && mode != Land::Keep { Land::PullRequest } else { mode };
    let other = |e: String| Stuck::Other(e);
    let up = crate::ship::remote_main(root).await;
    if let Some((remote, _)) = &up {
        let _ = git(ws, &["fetch", "--quiet", remote]).await;
    }
    let main = match &up {
        Some((_, m)) => m.clone(),
        None => crate::ship::main_branch(ws).await,
    };
    let target = match (&mode, &into) {
        (Land::Branch(b), _) | (_, Some(b)) => b.clone(),
        _ => main.clone(),
    };
    let remote_has = |r: &str, b: &str| {
        let r = format!("refs/remotes/{r}/{b}");
        async move { git(ws, &["show-ref", "--verify", "--quiet", &r]).await.is_ok() }
    };
    let onto = match &up {
        Some((r, m)) => {
            if remote_has(r, &target).await {
                format!("{r}/{target}")
            } else {
                format!("{r}/{m}")
            }
        }
        None => {
            if mode != Land::Keep && git(ws, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{target}")]).await.is_err() {
                git(root, &["branch", &target, &main]).await.map_err(other)?;
            }
            target.clone()
        }
    };
    let branch = git(ws, &["rev-parse", "--abbrev-ref", "HEAD"]).await.map_err(other)?;
    let started = match git(ws, &["rev-parse", "--verify", "--quiet", &crate::worktree::base_ref(&branch)]).await.ok().filter(|b| !b.trim().is_empty()) {
        Some(b) => Some(b),
        None => crate::proof::base_of(ws, &crate::ship::main_branch(ws).await).await,
    };
    let since = started.clone().unwrap_or_else(|| onto.clone());
    let mut add = vec!["add", "-A", "--", "."];
    add.extend(LITTER);
    git(ws, &add).await.map_err(other)?;
    if !git(ws, &["diff", "--cached", "--name-only"]).await.map_err(other)?.is_empty() {
        let message = subject(&backend, ws, &since, title).await;
        git(ws, &["commit", "-q", "-m", &message]).await.map_err(other)?;
    }
    if mode == Land::Keep {
        return Ok(Landed::Kept { branch: branch.clone(), said: format!("Kept on {branch}.") });
    }
    let mut not = vec![onto.clone()];
    if let Some(b) = &started {
        not.push(b.clone());
    }
    let local = format!("refs/heads/{}", crate::ship::main_branch(ws).await);
    if up.is_some() && git(ws, &["rev-parse", "--verify", "--quiet", &local]).await.is_ok() {
        not.push(local);
    }
    let own_of = |tip: &str| {
        let mut list = vec!["rev-list".to_owned(), "--reverse".to_owned(), "--no-merges".to_owned(), tip.to_owned(), "--not".to_owned()];
        list.extend(not.iter().cloned());
        async move {
            let args: Vec<&str> = list.iter().map(String::as_str).collect();
            git(ws, &args).await.map(|out| out.lines().map(str::to_owned).filter(|l| !l.is_empty()).collect::<Vec<String>>())
        }
    };
    let saved = saved_ref(&branch);
    let mut own = own_of("HEAD").await.map_err(other)?;
    if own.is_empty()
        && git(ws, &["rev-parse", "--verify", "--quiet", &saved]).await.is_ok()
        && !own_of(&saved).await.map_err(other)?.is_empty()
    {
        git(ws, &["reset", "-q", "--hard", &saved]).await.map_err(other)?;
        own = own_of("HEAD").await.map_err(other)?;
    }
    if own.len() as u64 > MOST_OWN {
        return Err(Stuck::Blocked(format!("its branch carries {} commits that aren't on {onto}, far more than one task makes: merge it by hand", own.len())));
    }
    let before = git(ws, &["rev-parse", "HEAD"]).await.map_err(other)?;
    git(ws, &["update-ref", &saved, before.trim()]).await.map_err(other)?;
    let pinned = git(ws, &["rev-parse", &onto]).await.map_err(other)?.trim().to_owned();
    if let (Land::Branch(b), Some((remote, _))) = (&mode, &up)
        && *b != main
        && remote_has(remote, b).await
    {
        let head = before.trim();
        let from = started.as_deref().map(str::trim);
        let inside = |a: String, b: String| async move { git(ws, &["merge-base", "--is-ancestor", &a, &b]).await.is_ok() };
        let sha = git(ws, &["rev-parse", "--short", head]).await.unwrap_or_default();
        if from != Some(head) && inside(head.to_owned(), pinned.clone()).await {
            return Ok(Landed::Merged { sha, said: format!("Its work is on {remote}/{b} already.") });
        }
        if b.starts_with("tessel/") && from == Some(pinned.as_str()) && !inside(pinned.clone(), head.to_owned()).await && inside(format!("{remote}/{main}"), head.to_owned()).await {
            for command in verify {
                checked(ws, root, command, verify, &pinned, None, tell).await?;
            }
            git(ws, &["push", &format!("--force-with-lease=refs/heads/{b}:{pinned}"), remote, &format!("HEAD:refs/heads/{b}")]).await.map_err(|e| Stuck::Blocked(format!("couldn't push to {remote}/{b}: {}", e.lines().last().unwrap_or(&e))))?;
            return Ok(Landed::Merged { sha, said: format!("Rebased onto {main} and pushed to {remote}/{b}.") });
        }
    }
    git(ws, &["reset", "-q", "--hard", &pinned]).await.map_err(other)?;
    if !own.is_empty() {
        let mut pick = vec!["cherry-pick", "--allow-empty", "--keep-redundant-commits"];
        pick.extend(own.iter().map(String::as_str));
        if git(ws, &pick).await.is_err() {
            let files: Vec<String> = git(ws, &["diff", "--name-only", "--diff-filter=U"]).await.unwrap_or_default().lines().map(str::to_owned).collect();
            let _ = git(ws, &["cherry-pick", "--abort"]).await;
            let _ = git(ws, &["reset", "-q", "--hard", &before]).await;
            return Err(Stuck::Conflict(files));
        }
    }
    let _ = git(ws, &["update-ref", &crate::worktree::base_ref(&branch), &pinned]).await;
    let regenerate = crate::rules::at_landing(root, ws).regenerate;
    for command in &regenerate {
        let v = crate::proof::run_check(ws, command, None).await;
        if !v.ok {
            return Err(Stuck::Checks(format!("{command}\n{}", v.output)));
        }
    }
    if !regenerate.is_empty() {
        git(ws, &add).await.map_err(other)?;
        if !git(ws, &["diff", "--cached", "--name-only"]).await.map_err(other)?.is_empty() {
            git(ws, &["commit", "-q", "-m", "chore: regenerate"]).await.map_err(other)?;
        }
    }
    let same = regenerate.is_empty() && started.as_deref().map(str::trim) == Some(pinned.as_str());
    let mut known = crate::passed::here(ws).await;
    if let Some(k) = known.as_mut().filter(|_| concerns.is_none()) {
        crate::reach::settle(ws, verify, &pinned, k).await;
    }
    let left = known.as_ref().map_or_else(|| verify.to_vec(), |k| k.due(verify));
    let mut due: Vec<String> = left.iter().filter(|c| concerns.is_none() && !(same && proven.contains(c)) && !slow.contains(c)).cloned().collect();
    let mut away = match helpers {
        Some(h) if !due.is_empty() => h.start(ws, root, &with_installs(verify, &due)).await,
        _ => None,
    };
    while !due.is_empty() {
        let here = due.iter().position(|c| away.as_ref().is_none_or(|a| !a.has(c)));
        let (command, first) = match (here, away.as_mut()) {
            (None, Some(a)) => {
                tell(Step::Checking);
                a.next(&due).await.unwrap_or_else(|| (due[0].clone(), None))
            }
            (at, _) => (due[at.unwrap_or(0)].clone(), None),
        };
        due.retain(|c| *c != command);
        let command = &command;
        let parts = away.as_ref().filter(|_| first.is_some()).map_or_else(|| vec![command.clone()], |a| a.cut_from(command).1);
        let v = checked(ws, root, command, verify, &pinned, first, tell).await?;
        due.retain(|c| !parts.contains(c));
        for command in parts {
            if let Some(k) = known.as_mut() {
                k.remember(&tessel_proto::proof::Verified { command, ..v.clone() });
            }
        }
        if v.ms >= crate::proof::SLOW_MS {
            slow.push(command.clone());
        }
    }
    let message = subject(&backend, ws, &onto, title).await;
    let closes = match issue {
        Some(url) if target == main => crate::issues::closes(root, url).await.map(|n| format!("Closes #{n}")),
        _ => None,
    };
    match mode {
        Land::Main | Land::Branch(_) => {
            if git(ws, &["rev-list", "--count", &format!("{pinned}..HEAD")]).await.map_err(other)?.trim() == "0" {
                return Err(Stuck::Nothing);
            }
            let there = checked_out_in(root, &target).await;
            let dirty = match &there {
                Some(dir) => !git(dir, &["status", "--porcelain", "--untracked-files=no"]).await.map_err(other)?.is_empty(),
                None => false,
            };
            if dirty && up.is_none() {
                return Err(Stuck::Blocked(format!("{target} is checked out with changes of its own")));
            }
            git(ws, &["reset", "--soft", &pinned]).await.map_err(other)?;
            let whole = match &closes {
                Some(c) => format!("{message}\n\n{c}"),
                None => message.clone(),
            };
            git(ws, &["commit", "-q", "-m", &whole]).await.map_err(other)?;
            let new = git(ws, &["rev-parse", "HEAD"]).await.map_err(other)?;
            git(ws, &["update-ref", &squashed_ref(&branch), new.trim()]).await.map_err(other)?;
            if let Some((remote, _)) = &up {
                git(ws, &["push", remote, &format!("HEAD:refs/heads/{target}")]).await.map_err(|e| {
                    if e.contains("[rejected]") || e.contains("cannot lock ref") {
                        Stuck::Moved(format!("{target} kept moving while this was checked: landing it again on top"))
                    } else {
                        Stuck::Blocked(format!("couldn't push to {remote}/{target}: {}", e.lines().last().unwrap_or(&e)))
                    }
                })?;
                let _ = git(ws, &["update-ref", &format!("refs/remotes/{remote}/{target}"), &new]).await;
                let local = format!("refs/heads/{target}");
                match &there {
                    Some(dir) if !dirty => {
                        let _ = git(dir, &["merge", "--ff-only", "-q", &new]).await;
                    }
                    Some(_) => {}
                    None => {
                        if let Ok(old) = git(ws, &["rev-parse", "--verify", "--quiet", &local]).await
                            && git(ws, &["merge-base", "--is-ancestor", &old, &new]).await.is_ok()
                        {
                            let _ = git(ws, &["update-ref", &local, &new, &old]).await;
                        }
                    }
                }
                let sha = git(ws, &["rev-parse", "--short", "HEAD"]).await.unwrap_or_default();
                return Ok(Landed::Merged { sha, said: format!("Pushed to {remote}/{target}.") });
            }
            match &there {
                Some(dir) => {
                    git(dir, &["merge", "--ff-only", &branch]).await.map_err(other)?;
                }
                None => {
                    git(ws, &["update-ref", &format!("refs/heads/{target}"), new.trim(), &pinned]).await.map_err(|_| Stuck::Moved(format!("{target} moved while this was checked: landing it again on top")))?;
                }
            }
            let sha = git(ws, &["rev-parse", "--short", &format!("refs/heads/{target}")]).await.unwrap_or_default();
            Ok(Landed::Merged { sha, said: format!("Merged into {target}.") })
        }
        Land::PullRequest if let Some(url) = pr => {
            let remote = up.as_ref().map_or_else(|| "origin".to_owned(), |(r, _)| r.clone());
            git(ws, &["push", "--force-with-lease", "-u", &remote, "HEAD"]).await.map_err(other)?;
            let body = [concerns.map(|c| format!("**Not finished:** {c}")), evidence.map(str::to_owned), closes].into_iter().flatten().collect::<Vec<_>>().join("\n\n");
            if !body.is_empty() {
                let _ = tokio::process::Command::new("gh").args(["pr", "edit", url, "--body", &body]).current_dir(root).stdin(std::process::Stdio::null()).output().await;
            }
            if concerns.is_none() {
                let _ = tokio::process::Command::new("gh").args(["pr", "ready", url]).current_dir(root).stdin(std::process::Stdio::null()).output().await;
            }
            Ok(Landed::Opened { url: url.to_owned(), said: "Pushed the fix to its pull request.".into() })
        }
        Land::PullRequest => {
            let (said, url) = crate::ship::ship(ws, root, title, ShipStep::PullRequest { title: message, body: [concerns.map(|c| format!("**Not finished:** {c}")), evidence.map(str::to_owned), closes].into_iter().flatten().collect::<Vec<_>>().join("\n\n"), draft: concerns.is_some() }).await.map_err(other)?;
            if let (Some(b), Some(url)) = (&into, &url)
                && onto.ends_with(&format!("/{b}"))
            {
                crate::ship::into(root, url, b).await;
            }
            Ok(Landed::Opened { url: url.unwrap_or_default(), said })
        }
        Land::Keep => unreachable!(),
    }
}

pub async fn already(ws: &Path, root: &Path, mode: &Land, since_ms: u64) -> Option<Landed> {
    match mode {
        Land::Keep => None,
        Land::PullRequest if since_ms == u64::MAX => None,
        Land::PullRequest => crate::ci::open_pr(ws).await.map(|url| Landed::Opened { url, said: "Its pull request was open already.".into() }),
        Land::Main | Land::Branch(_) => {
            let target = match mode {
                Land::Branch(b) => b.clone(),
                _ => crate::ship::main_branch(ws).await,
            };
            let there = match crate::ship::remote_main(root).await {
                Some((r, _)) => format!("refs/remotes/{r}/{target}"),
                None => format!("refs/heads/{target}"),
            };
            let branch = git(ws, &["rev-parse", "--abbrev-ref", "HEAD"]).await.ok()?;
            if let Ok(squashed) = git(ws, &["rev-parse", "--verify", "--quiet", &squashed_ref(branch.trim())]).await
                && git(root, &["merge-base", "--is-ancestor", squashed.trim(), &there]).await.is_ok()
            {
                let sha = git(ws, &["rev-parse", "--short", squashed.trim()]).await.ok()?;
                return Some(Landed::Merged { sha, said: format!("It had landed on {target} already, before tessel restarted.") });
            }
            if !git(ws, &["status", "--porcelain", "--untracked-files=no"]).await.ok()?.is_empty() {
                return None;
            }
            let head = git(ws, &["rev-parse", "HEAD"]).await.ok()?;
            git(root, &["merge-base", "--is-ancestor", &head, &there]).await.ok()?;
            let when: u64 = git(ws, &["log", "-1", "--format=%ct", &head]).await.ok()?.trim().parse().ok()?;
            if when * 1000 + 1000 <= since_ms {
                return None;
            }
            let sha = git(ws, &["rev-parse", "--short", &head]).await.ok()?;
            Some(Landed::Merged { sha, said: format!("It had landed on {target} already, before tessel restarted.") })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sh(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn repo() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let base = tempfile::tempdir().unwrap();
        let (root, ws) = (base.path().join("root"), base.path().join("ws"));
        std::fs::create_dir_all(&root).unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"]] {
            sh(&root, args);
        }
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        std::fs::write(root.join("b.txt"), "b\n").unwrap();
        sh(&root, &["add", "-A"]);
        sh(&root, &["commit", "-q", "-m", "feat: start"]);
        sh(&root, &["worktree", "add", "-q", "-b", "tessel/t1", ws.to_str().unwrap()]);
        (base, root, ws)
    }

    fn backend() -> Arc<dyn Backend> {
        Arc::new(tessel_agent::replay::ReplayBackend::new(vec![vec![]]))
    }

    #[tokio::test]
    async fn a_task_lands_as_one_commit_on_main_after_its_checks_pass_on_top_of_main() {
        let (_base, root, ws) = repo();
        std::fs::write(ws.join("a.txt"), "two\n").unwrap();
        sh(&ws, &["commit", "-q", "-am", "fix: count to two"]);
        std::fs::write(ws.join("c.txt"), "loose\n").unwrap();
        std::fs::create_dir_all(ws.join("__pycache__")).unwrap();
        std::fs::write(ws.join("__pycache__/a.cpython-39.pyc"), "junk").unwrap();
        std::fs::write(ws.join(".DS_Store"), "junk").unwrap();
        std::fs::write(root.join("b.txt"), "moved on\n").unwrap();
        sh(&root, &["commit", "-q", "-am", "chore: meanwhile"]);
        let landed = land(backend(), &ws, &root, "Count to two", &["test -f c.txt".into()], Land::Main, None, None, None, None).await.unwrap();
        let Landed::Merged { sha, .. } = landed else { panic!() };
        assert_eq!(sha, sh(&root, &["rev-parse", "--short", "HEAD"]));
        assert_eq!(sh(&root, &["log", "-1", "--format=%s"]), "fix: what the replay agent would say", "uncommitted work is committed, then all of it squashed");
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "two\n");
        assert_eq!(std::fs::read_to_string(root.join("b.txt")).unwrap(), "moved on\n", "on top of what main got meanwhile");
        let files = sh(&root, &["show", "--name-only", "--format=", "HEAD"]);
        assert!(files.contains("c.txt") && !files.contains("pycache") && !files.contains("DS_Store"), "build litter isn't landed: {files}");
    }

    #[tokio::test]
    async fn generated_files_are_made_again_on_top_of_main_and_land_with_the_change() {
        let (_base, root, ws) = repo();
        std::fs::create_dir_all(root.join(".tessel")).unwrap();
        std::fs::write(root.join(".tessel/settings.toml"), "[proof]\nregenerate = \"cat a.txt b.txt > all.txt\"\n").unwrap();
        sh(&root, &["add", "-A"]);
        sh(&root, &["commit", "-q", "-m", "chore: generate"]);
        sh(&ws, &["rebase", "-q", "main"]);
        std::fs::write(ws.join("a.txt"), "two\n").unwrap();
        sh(&ws, &["commit", "-q", "-am", "fix: count to two"]);
        std::fs::write(root.join("b.txt"), "moved on\n").unwrap();
        sh(&root, &["commit", "-q", "-am", "chore: meanwhile"]);
        land(backend(), &ws, &root, "Count to two", &[], Land::Main, None, None, None, None).await.unwrap();
        assert_eq!(sh(&root, &["show", "main:all.txt"]), "two\nmoved on", "made from the change on top of what main has now");
    }

    #[tokio::test]
    async fn main_moving_while_the_checks_run_is_never_undone_by_the_landing() {
        for checked_out in [true, false] {
            let (_base, root, ws) = repo();
            if !checked_out {
                sh(&root, &["checkout", "-q", "--detach"]);
            }
            std::fs::write(ws.join("a.txt"), "two\n").unwrap();
            sh(&ws, &["commit", "-q", "-am", "fix: count to two"]);
            let r = root.to_str().unwrap();
            let sneak = if checked_out {
                format!("echo meanwhile > {r}/sneak.txt && git -C {r} add sneak.txt && git -C {r} commit -qm 'feat: meanwhile'")
            } else {
                format!("t=$(mktemp -d)/m && git -C {r} worktree add -q $t main && echo meanwhile > $t/sneak.txt && git -C $t add sneak.txt && git -C $t commit -qm 'feat: meanwhile'")
            };
            let landed = land(backend(), &ws, &root, "Count to two", &[sneak], Land::Main, None, None, None, None).await;
            assert!(landed.is_err(), "checked out: {checked_out}: {landed:?}");
            assert_eq!(sh(&root, &["show", "main:sneak.txt"]), "meanwhile", "checked out: {checked_out}: what reached main meanwhile is still there");
        }
    }

    #[tokio::test]
    async fn with_a_remote_it_lands_on_the_remote_s_main_and_a_stale_local_main_changes_nothing() {
        let base = tempfile::tempdir().unwrap();
        let (seed, bare, clone) = (base.path().join("seed"), base.path().join("origin.git"), base.path().join("clone"));
        std::fs::create_dir_all(&seed).unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"]] {
            sh(&seed, args);
        }
        std::fs::write(seed.join("a.txt"), "one\n").unwrap();
        sh(&seed, &["add", "-A"]);
        sh(&seed, &["commit", "-q", "-m", "feat: start"]);
        sh(base.path(), &["clone", "-q", "--bare", seed.to_str().unwrap(), bare.to_str().unwrap()]);
        sh(base.path(), &["clone", "-q", bare.to_str().unwrap(), clone.to_str().unwrap()]);
        for args in [&["config", "user.name", "t"][..], &["config", "user.email", "t@example.invalid"]] {
            sh(&clone, args);
        }
        std::fs::write(clone.join("stale.txt"), "only here\n").unwrap();
        sh(&clone, &["add", "-A"]);
        sh(&clone, &["commit", "-q", "-m", "chore: local only"]);
        sh(&clone, &["checkout", "-q", "-b", "feature/elsewhere"]);
        std::fs::write(seed.join("b.txt"), "upstream\n").unwrap();
        sh(&seed, &["add", "-A"]);
        sh(&seed, &["commit", "-q", "-m", "feat: upstream moved"]);
        sh(&seed, &["push", "-q", bare.to_str().unwrap(), "main"]);
        sh(&clone, &["fetch", "-q", "origin"]);
        let ws = base.path().join("ws");
        sh(&clone, &["worktree", "add", "-q", "-b", "tessel/t9", ws.to_str().unwrap(), "origin/main"]);
        let start = sh(&clone, &["rev-parse", "origin/main"]);
        sh(&clone, &["update-ref", &crate::worktree::base_ref("tessel/t9"), &start]);
        std::fs::write(ws.join("a.txt"), "two\n").unwrap();
        sh(&ws, &["commit", "-q", "-am", "fix: count to two"]);
        sh(&ws, &["rebase", "-q", "--onto", "main", &start]);
        assert!(ws.join("stale.txt").exists(), "the branch now sits on the stale local main, as an old landing left it");
        let landed = land(backend(), &ws, &clone, "Count to two", &[], Land::Main, None, None, None, None).await.unwrap();
        let Landed::Merged { said, .. } = landed else { panic!() };
        assert_eq!(said, "Pushed to origin/main.");
        assert_eq!(sh(&bare, &["log", "--format=%s", "main"]), "fix: count to two\nfeat: upstream moved\nfeat: start", "one commit on top of the remote's main");
        assert!(sh(&bare, &["ls-tree", "-r", "--name-only", "main"]).lines().all(|f| f != "stale.txt"), "nothing from the stale local main");
        assert_eq!(sh(&clone, &["log", "-1", "--format=%s", "main"]), "chore: local only", "a diverged local main is left alone");
    }

    #[tokio::test]
    async fn work_is_put_on_top_of_what_landed_meanwhile_and_a_conflict_leaves_it_as_it_was() {
        let (_base, root, ws) = repo();
        std::fs::write(ws.join("a.txt"), "two\n").unwrap();
        assert_eq!(freshen(&ws, &root, &Land::Main).await, Fresh::Same, "what isn't committed yet is left alone");
        sh(&ws, &["commit", "-q", "-am", "fix: count to two"]);
        assert_eq!(freshen(&ws, &root, &Land::Main).await, Fresh::Same, "nothing landed");
        std::fs::write(root.join("b.txt"), "bb\n").unwrap();
        sh(&root, &["commit", "-q", "-am", "feat: b"]);
        assert_eq!(freshen(&ws, &root, &Land::Keep).await, Fresh::Same, "work that stays on its branch stays");
        assert_eq!(freshen(&ws, &root, &Land::Main).await, Fresh::Moved);
        assert_eq!(sh(&ws, &["log", "--format=%s"]), "fix: count to two\nfeat: b\nfeat: start");
        assert_eq!(crate::proof::change(&ws).await.unwrap().paths, ["a.txt"], "only its own work is its change");
        std::fs::write(root.join("a.txt"), "three\n").unwrap();
        sh(&root, &["commit", "-q", "-am", "feat: three"]);
        let before = sh(&ws, &["rev-parse", "HEAD"]);
        assert_eq!(freshen(&ws, &root, &Land::Main).await, Fresh::Conflict(vec!["a.txt".into()]));
        assert_eq!((sh(&ws, &["rev-parse", "HEAD"]), sh(&ws, &["status", "--porcelain"])), (before, String::new()));
        assert!(conflict_prompt(&root, "main", &["a.txt".into()], false).contains("Run `git rebase main`, resolve"));

        let _ = git(&ws, &["merge", "-q", "main"]).await;
        std::fs::write(ws.join("a.txt"), "two and three\n").unwrap();
        sh(&ws, &["commit", "-q", "-am", "chore: merge main"]);
        assert!(crate::proof::change(&ws).await.unwrap().diff.contains("two and three"));
        assert_eq!(freshen(&ws, &root, &Land::Main).await, Fresh::Moved);
        assert_eq!(sh(&ws, &["log", "--format=%s"]), "fix: count to two\nfeat: three\nfeat: b\nfeat: start", "how it was merged is kept, in one commit that can't conflict again");
        assert_eq!((std::fs::read_to_string(ws.join("a.txt")).unwrap().as_str(), sh(&ws, &["status", "--porcelain"])), ("two and three\n", String::new()));
        assert_eq!(crate::proof::change(&ws).await.unwrap().paths, ["a.txt"], "what others did isn't its change");
        assert_eq!(freshen(&ws, &root, &Land::Main).await, Fresh::Same);
        assert!(matches!(land(backend(), &ws, &root, "Count", &[], Land::Main, None, None, None, None).await, Ok(Landed::Merged { .. })));
    }

    #[tokio::test]
    async fn work_that_started_early_keeps_only_its_own_part_once_the_first_task_is_done() {
        for (how, theirs) in [("landed as it was", "one\n"), ("landed with a fix", "one, fixed\n"), ("dropped", ""), ("clashes", "one\n")] {
            let (_base, root, ws) = repo();
            let commit = |at: &Path, file: &str, text: &str, said: &str| {
                std::fs::write(at.join(file), text).unwrap();
                sh(at, &["add", "-A"]);
                sh(at, &["commit", "-q", "-m", said]);
            };
            commit(&ws, "theirs.txt", "one\n", "feat: theirs, first try");
            commit(&ws, "more.txt", "m\n", "feat: theirs, second try");
            let at = "refs/tessel/early/t1-abc";
            sh(&ws, &["update-ref", at, "HEAD"]);
            let branch = sh(&ws, &["rev-parse", "--abbrev-ref", "HEAD"]);
            sh(&ws, &["update-ref", &crate::worktree::base_ref(&branch), "HEAD"]);
            commit(&ws, "mine.txt", "mine\n", "feat: mine");
            assert_eq!(crate::proof::change(&ws).await.unwrap().paths, ["mine.txt"], "only its own work is read as its change");
            if how == "clashes" {
                commit(&root, "mine.txt", "somebody else's\n", "feat: clash");
            }
            if !theirs.is_empty() {
                std::fs::write(root.join("more.txt"), "m\n").unwrap();
                commit(&root, "theirs.txt", theirs, "feat: theirs");
            }
            let fresh = step_off(&ws, &root, &Land::Main, at).await;
            if how == "clashes" {
                assert_eq!(fresh, Fresh::Conflict(vec!["mine.txt".into()]));
                let _ = git(&ws, &["rebase", "-q", "--onto", "main", at]).await;
                std::fs::write(ws.join("mine.txt"), "both\n").unwrap();
                sh(&ws, &["add", "-A"]);
                sh(&ws, &["-c", "core.editor=true", "rebase", "--continue"]);
                assert_eq!(step_off(&ws, &root, &Land::Main, at).await, Fresh::Moved, "its agent sorted it out");
            } else {
                assert_eq!(fresh, Fresh::Moved, "{how}");
                assert_eq!(std::fs::read_to_string(ws.join("theirs.txt")).unwrap_or_default(), theirs, "{how}");
            }
            assert_eq!(sh(&ws, &["log", "--format=%s", "main..HEAD"]), "feat: mine", "{how}");
            assert_eq!(crate::proof::change(&ws).await.unwrap().paths, ["mine.txt"], "{how}");
            std::fs::write(ws.join("loose.txt"), "x").unwrap();
        }
        let (_base, root, ws) = repo();
        let branch = sh(&ws, &["rev-parse", "--abbrev-ref", "HEAD"]);
        std::fs::write(ws.join("a.txt"), "theirs\n").unwrap();
        sh(&ws, &["commit", "-q", "-am", "feat: theirs"]);
        sh(&ws, &["update-ref", "refs/tessel/early/t1-abc", "HEAD"]);
        sh(&ws, &["update-ref", &crate::worktree::base_ref(&branch), "HEAD"]);
        std::fs::write(ws.join("a.txt"), "loose\n").unwrap();
        assert_eq!(step_off(&ws, &root, &Land::Main, "refs/tessel/early/t1-abc").await, Fresh::Conflict(Vec::new()), "loose work is never carried on in silence");
    }

    #[tokio::test]
    async fn a_branch_that_moves_while_the_last_checks_run_is_landed_on_again() {
        let base = tempfile::tempdir().unwrap();
        let (seed, bare, clone, ws) = (base.path().join("seed"), base.path().join("origin.git"), base.path().join("clone"), base.path().join("ws"));
        std::fs::create_dir_all(&seed).unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.invalid"], &["commit", "-q", "--allow-empty", "-m", "feat: start"]] {
            sh(&seed, args);
        }
        sh(base.path(), &["clone", "-q", "--bare", seed.to_str().unwrap(), bare.to_str().unwrap()]);
        sh(base.path(), &["clone", "-q", bare.to_str().unwrap(), clone.to_str().unwrap()]);
        for args in [&["config", "user.name", "t"][..], &["config", "user.email", "t@example.invalid"], &["worktree", "add", "-q", "-b", "tessel/t9", ws.to_str().unwrap(), "origin/main"]] {
            sh(&clone, args);
        }
        std::fs::write(ws.join("a.txt"), "two\n").unwrap();
        sh(&ws, &["add", "-A"]);
        sh(&ws, &["commit", "-q", "-m", "feat: a"]);
        let (s, b, ran) = (seed.display(), bare.display(), base.path().join("ran"));
        let other = format!("echo x >> {r}; [ $(wc -l < {r}) -gt 1 ] || (cd {s} && echo b > b.txt && git add -A && git commit -qm 'feat: b' && git push -q {b} main)", r = ran.display());
        let landed = land(backend(), &ws, &clone, "Add a", &[other], Land::Main, None, None, None, None).await;
        assert!(matches!(&landed, Ok(Landed::Merged { .. })), "{landed:?}");
        assert_eq!(sh(&bare, &["log", "--format=%s", "main"]), "feat: a\nfeat: b\nfeat: start");
        assert_eq!(std::fs::read_to_string(&ran).unwrap().lines().count(), 2, "and what's quick is checked again on top of it");
    }

    #[tokio::test]
    async fn landing_an_issue_s_task_closes_that_issue_when_it_reaches_github_and_no_other() {
        let (_base, root, ws) = repo();
        sh(&root, &["remote", "add", "origin", "https://github.com/o/r.git"]);
        std::fs::write(ws.join("a.txt"), "two\n").unwrap();
        sh(&ws, &["commit", "-q", "-am", "fix: count to two"]);
        land(backend(), &ws, &root, "Count to two", &[], Land::Main, None, Some("https://github.com/o/r/issues/9"), None, None).await.unwrap();
        assert_eq!(sh(&root, &["log", "-1", "--format=%B"]), "fix: count to two\n\nCloses #9");
        assert!(!sh(&root, &["log", "-1", "--format=%B"]).to_lowercase().contains("co-authored"));
        std::fs::write(ws.join("b.txt"), "three\n").unwrap();
        sh(&ws, &["commit", "-q", "-am", "fix: three"]);
        land(backend(), &ws, &root, "Three", &[], Land::Main, None, Some("https://github.com/someone/else/issues/9"), None, None).await.unwrap();
        assert_eq!(sh(&root, &["log", "-1", "--format=%B"]), "fix: three", "another repository's issue isn't closed from here");
    }

    #[tokio::test]
    async fn what_was_just_proven_isnt_checked_again_unless_main_moved_under_it() {
        let (_base, root, ws) = repo();
        std::fs::write(ws.join("c.txt"), "c\n").unwrap();
        let fails = ["false".to_owned()];
        let landed = land_proven(backend(), &ws, &root, "Add c", &fails, Land::Main, None, None, None, None, &fails, None, &|_| {}).await;
        assert!(landed.is_ok(), "{landed:?}");

        let (_base, root, ws) = repo();
        std::fs::write(ws.join("c.txt"), "c\n").unwrap();
        std::fs::write(root.join("b.txt"), "moved\n").unwrap();
        sh(&root, &["commit", "-q", "-am", "feat: main moves"]);
        let landed = land_proven(backend(), &ws, &root, "Add c", &fails, Land::Main, None, None, None, None, &fails, None, &|_| {}).await;
        assert!(matches!(landed, Err(Stuck::Checks(_))), "{landed:?}");
    }

    #[tokio::test]
    async fn a_conflict_or_a_failing_check_stops_it_and_says_why_and_main_is_untouched() {
        let (_base, root, ws) = repo();
        std::fs::write(ws.join("a.txt"), "mine\n").unwrap();
        sh(&ws, &["commit", "-q", "-am", "fix: mine"]);
        std::fs::write(root.join("a.txt"), "theirs\n").unwrap();
        sh(&root, &["commit", "-q", "-am", "fix: theirs"]);
        let before = sh(&root, &["rev-parse", "HEAD"]);
        assert_eq!(land(backend(), &ws, &root, "x", &[], Land::Main, None, None, None, None).await, Err(Stuck::Conflict(vec!["a.txt".into()])));
        assert_eq!(sh(&ws, &["status", "--porcelain"]), "", "the rebase was taken back");

        sh(&ws, &["reset", "-q", "--hard", "main"]);
        std::fs::write(ws.join("b.txt"), "new\n").unwrap();
        sh(&ws, &["commit", "-q", "-am", "fix: b"]);
        let stuck = land(backend(), &ws, &root, "x", &["echo 'error: nope' && false".into()], Land::Main, None, None, None, None).await.unwrap_err();
        assert!(matches!(&stuck, Stuck::Checks(out) if out.contains("error: nope")), "{stuck:?}");
        assert_eq!(sh(&root, &["rev-parse", "HEAD"]), before);
        assert_eq!(subject(&backend(), &ws, "main", "x").await, "fix: b", "a single typed commit keeps its own subject, for free");
    }

    #[tokio::test]
    async fn a_task_can_land_on_another_branch_or_stay_on_its_own() {
        let (_base, root, ws) = repo();
        std::fs::write(ws.join("a.txt"), "two\n").unwrap();
        sh(&ws, &["commit", "-q", "-am", "fix: two"]);
        let Landed::Merged { said, .. } = land(backend(), &ws, &root, "Two", &[], Land::Branch("staging".into()), None, None, None, None).await.unwrap() else { panic!() };
        assert_eq!(said, "Merged into staging.");
        assert_eq!(sh(&root, &["log", "-1", "--format=%s", "staging"]), "fix: two", "a branch nobody has checked out is moved along");
        assert_eq!(sh(&root, &["log", "-1", "--format=%s", "main"]), "feat: start", "main is left alone");
        std::fs::write(ws.join("b.txt"), "kept\n").unwrap();
        let Landed::Kept { branch, .. } = land(backend(), &ws, &root, "Keep", &[], Land::Keep, None, None, None, None).await.unwrap() else { panic!() };
        assert_eq!(branch, "tessel/t1");
        assert_eq!(sh(&ws, &["status", "--porcelain"]), "", "its work is committed on its own branch");
    }

    fn on_a_pull_request_s_branch() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let (base, root, ws) = repo();
        let bare = base.path().join("origin.git");
        sh(&root, &["worktree", "remove", "--force", ws.to_str().unwrap()]);
        sh(&root, &["branch", "-D", "tessel/t1"]);
        sh(&root, &["checkout", "-q", "-b", "tessel/pr"]);
        std::fs::write(root.join("b.txt"), "from the pull request\n").unwrap();
        sh(&root, &["commit", "-q", "-am", "feat: the pull request"]);
        sh(&root, &["checkout", "-q", "main"]);
        sh(base.path(), &["clone", "-q", "--bare", root.to_str().unwrap(), bare.to_str().unwrap()]);
        sh(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
        sh(&root, &["fetch", "-q", "origin"]);
        sh(&root, &["branch", "-q", "-u", "origin/main", "main"]);
        sh(&root, &["worktree", "add", "-q", "--no-track", "-b", "tessel/follow", ws.to_str().unwrap(), "origin/tessel/pr"]);
        sh(&ws, &["update-ref", &crate::worktree::base_ref("tessel/follow"), "origin/tessel/pr"]);
        (base, root, ws)
    }

    #[tokio::test]
    async fn a_follow_up_whose_agent_pushed_to_the_pull_request_itself_has_landed() {
        let (_base, root, ws) = on_a_pull_request_s_branch();
        let to = Land::Branch("tessel/pr".into());
        assert_eq!(land(backend(), &ws, &root, "Feedback", &[], to.clone(), None, None, None, None).await.unwrap_err(), Stuck::Nothing, "an agent that did nothing has nothing to land");
        std::fs::write(ws.join("a.txt"), "fixed\n").unwrap();
        sh(&ws, &["commit", "-q", "-am", "fix: the feedback"]);
        sh(&ws, &["push", "-q", "origin", "HEAD:tessel/pr"]);
        let Landed::Merged { said, .. } = land(backend(), &ws, &root, "Feedback", &[], to, None, None, None, None).await.unwrap() else { panic!() };
        assert_eq!(said, "Its work is on origin/tessel/pr already.");
    }

    #[tokio::test]
    async fn a_pull_request_rebased_onto_main_is_pushed_over_its_old_branch_unless_someone_else_pushed() {
        for someone in [false, true] {
            let (base, root, ws) = on_a_pull_request_s_branch();
            std::fs::write(root.join("b.txt"), "from main\n").unwrap();
            sh(&root, &["commit", "-q", "-am", "feat: meanwhile"]);
            sh(&root, &["push", "-q", "origin", "main"]);
            sh(&ws, &["fetch", "-q", "origin"]);
            sh(&ws, &["reset", "-q", "--hard", "origin/main"]);
            std::fs::write(ws.join("b.txt"), "both\n").unwrap();
            sh(&ws, &["commit", "-q", "-am", "feat: the pull request"]);
            if someone {
                let other = base.path().join("other");
                sh(&root, &["worktree", "add", "-q", "--detach", other.to_str().unwrap(), "origin/tessel/pr"]);
                std::fs::write(other.join("c.txt"), "theirs\n").unwrap();
                sh(&other, &["add", "-A"]);
                sh(&other, &["commit", "-q", "-m", "fix: theirs"]);
                sh(&other, &["push", "-q", "origin", "HEAD:tessel/pr"]);
            }
            let landed = land(backend(), &ws, &root, "Rebase", &["test -f a.txt".into()], Land::Branch("tessel/pr".into()), None, None, None, None).await;
            let there = sh(&root, &["ls-remote", "origin", "refs/heads/tessel/pr"]);
            if someone {
                assert!(landed.is_err(), "{landed:?}");
                assert!(!there.starts_with(&sh(&ws, &["rev-parse", "HEAD"])), "what they pushed is still there");
            } else {
                let Landed::Merged { said, .. } = landed.unwrap() else { panic!() };
                assert_eq!(said, "Rebased onto main and pushed to origin/tessel/pr.");
                assert!(there.starts_with(&sh(&ws, &["rev-parse", "HEAD"])), "{there}");
            }
        }
    }
}
