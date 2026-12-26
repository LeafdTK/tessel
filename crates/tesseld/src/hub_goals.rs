use super::*;
use tessel_proto::task::{TaskAct, TaskEventKind as Kind, TaskState};

const AWAY_MS: u64 = 20 * 60 * 1000;
const WAITED_MS: u64 = 10 * 60 * 1000;
const OWN_WAIT_MS: u64 = 60 * 1000;
const OWN_CALLS: usize = 2;
const OWN_CALL: &str = "This repository makes its own calls, so it decided: ";

static MOVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) async fn bring_up_to_date(repo: &std::path::Path, token: Option<&str>) -> Result<(), String> {
    let run = |args: Vec<String>| async move {
        let mut cmd = tokio::process::Command::new("git");
        cmd.arg("-C").arg(repo).args(&args).stdin(std::process::Stdio::null()).kill_on_drop(true);
        if let Some(t) = token {
            cmd.env("TESSEL_GH", t);
        }
        match tokio::time::timeout(std::time::Duration::from_secs(120), cmd.output()).await {
            Ok(Ok(o)) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned()),
            Ok(Ok(o)) => Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("git took over two minutes".into()),
        }
    };
    let _one = MOVING.lock().await;
    let (remote, branch) = crate::ship::remote_main(repo).await.ok_or("no remote to follow")?;
    let mut signed: Vec<String> = Vec::new();
    if token.is_some() {
        signed.extend(["-c", "credential.helper=", "-c", "credential.helper=!f() { echo username=x-access-token; echo password=$TESSEL_GH; }; f"].map(String::from));
    }
    let asks = |args: &[&str]| signed.iter().cloned().chain(args.iter().map(|a| (*a).to_owned())).collect::<Vec<_>>();
    run(asks(&["fetch", "-q", &remote])).await?;
    if !run(vec!["status".into(), "--porcelain".into()]).await?.is_empty() {
        return Ok(());
    }
    let tip = format!("{remote}/{branch}");
    match run(vec!["rev-parse".into(), "--abbrev-ref".into(), "HEAD".into()]).await?.as_str() {
        "HEAD" => run(vec!["checkout".into(), "-q".into(), "--detach".into(), tip]).await.map(drop),
        on if on == branch => {
            if run(vec!["merge".into(), "--ff-only".into(), "-q".into(), tip.clone()]).await.is_err()
                && let Err(e) = run(vec!["rebase".into(), "-q".into(), tip.clone()]).await
            {
                let _ = run(vec!["rebase".into(), "--abort".into()]).await;
                return Err(e);
            }
            if run(vec!["rev-list".into(), "--count".into(), format!("{tip}..HEAD")]).await? == "0" {
                return Ok(());
            }
            run(asks(&["push", "-q", &remote, &format!("HEAD:refs/heads/{branch}")])).await.map(drop)
        }
        _ => Ok(()),
    }
}

fn decides_now(t: &tessel_proto::task::Task, waited_ms: u64) -> bool {
    t.state == TaskState::Review
        && !t.plan
        && waited_ms >= OWN_WAIT_MS
        && t.failure != Some(tessel_proto::task::FailureClass::Infra)
        && (t.ask.is_some() || !t.options.is_empty() || t.failure.is_some())
        && t.notes.iter().filter(|n| n.by == "decided" && n.text.starts_with(OWN_CALL)).count() < OWN_CALLS
}

pub(super) fn away(acted_ms: u64, now: u64) -> bool {
    now.saturating_sub(acted_ms) >= AWAY_MS
}

pub(super) fn repo_slug(name: &str) -> String {
    let s: String = name.trim().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c.to_ascii_lowercase() } else { '-' }).collect();
    s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
}

impl Hub {
    pub(super) fn here(&self) -> bool {
        !away(self.acted_ms, now_ms())
    }

    pub(super) fn decided(&mut self, id: &str, text: String) -> Result<Response, RpcError> {
        if !self.tasks.contains_key(id) {
            return Err(RpcError::new(ErrorCode::NotFound, format!("there's no task {id}")));
        }
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Err(RpcError::new(ErrorCode::Invalid, "say what was decided"));
        }
        self.note(id, "decided", text.clone());
        self.record(id, Kind::Chose, format!("decided without you: {text}"));
        Ok(Response::Task { task: self.tasks[id].clone() })
    }

    pub(super) fn decide_owned(&mut self) {
        if self.settings.paused {
            return;
        }
        let now = now_ms();
        let due: Vec<(String, String)> = self
            .tasks
            .values()
            .filter(|t| decides_now(t, now.saturating_sub(self.state_since.get(&t.id).copied().unwrap_or(t.updated_ms))))
            .filter(|t| {
                let f = crate::board::factory(std::path::Path::new(&t.repo));
                f.decides_itself && !(t.failure.is_none() && crate::board::theirs_to_land(&f, t.risk))
            })
            .map(|t| (t.id.clone(), t.ask.clone().unwrap_or_else(|| "it was waiting on you".into())))
            .collect();
        for (id, ask) in due {
            if self.task_act(&id, TaskAct::Decide).is_ok() {
                let asked = crate::mentions::lead(&ask);
                self.note(&id, "decided", format!("{OWN_CALL}“{asked}”. Keep it, or tell it what to change."));
                self.task_saved(&id);
            }
        }
    }

    pub(super) fn keep_current(&mut self) {
        if self.kept_current.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(300)) {
            return;
        }
        self.kept_current = Some(std::time::Instant::now());
        let repos: std::collections::BTreeSet<String> = self.tasks.values().filter(|t| !t.state.finished()).map(|t| t.repo.clone()).collect();
        let token = self.sign_in_env().into_iter().find(|(k, _)| k == "GH_TOKEN").map(|(_, v)| v);
        for repo in repos.into_iter().filter(|r| crate::board::factory(std::path::Path::new(r)).decides_itself) {
            let token = token.clone();
            tokio::spawn(async move {
                if let Err(e) = bring_up_to_date(std::path::Path::new(&repo), token.as_deref()).await {
                    eprintln!("tesseld: keeping {repo} current: {e}");
                }
            });
        }
    }

    pub(super) fn decide_for_away(&mut self) {
        let now = now_ms();
        if !away(self.acted_ms, now) || !crate::profile::load(&self.cfg.paths.home).decide_when_away || self.settings.paused {
            return;
        }
        let due: Vec<(String, String)> = self
            .tasks
            .values()
            .filter(|t| t.state == TaskState::Review && !self.auto_decided.contains(&t.id))
            .filter(|t| t.failure.is_none() && !t.outcome.as_ref().is_some_and(|o| o.confirmed && o.kind == "blocked"))
            .filter(|t| t.ask.is_some() || !t.options.is_empty())
            .filter(|t| now.saturating_sub(self.state_since.get(&t.id).copied().unwrap_or(t.updated_ms)) >= WAITED_MS)
            .map(|t| (t.id.clone(), t.ask.clone().unwrap_or_else(|| "which option to take".into())))
            .collect();
        for (id, ask) in due {
            self.auto_decided.insert(id.clone());
            if self.task_act(&id, TaskAct::Decide).is_ok() {
                let asked = crate::mentions::lead(&ask);
                self.note(&id, "decided", format!("You were away, so it decided for itself: “{asked}”. Keep it, or tell it what to change."));
                self.task_saved(&id);
            }
        }
    }

    pub(super) fn repo_create(&mut self, client: ClientId, id: u64, name: String, owner: Option<String>, design: Option<String>) {
        let slug = repo_slug(&name);
        let kept = self.cfg.paths.home.clone();
        let design = match design.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
            Some("none") => None,
            Some(d) => Some(d.to_owned()),
            None => crate::design::default(&kept),
        };
        let tx = self.tx.clone();
        let env = self.sign_in_env();
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
        tokio::spawn(async move {
            let result = make_repo(&home, &slug, owner.as_deref(), design.as_deref().map(|d| (kept.as_path(), d)), &env).await.map_err(|e| RpcError::new(ErrorCode::Internal, e));
            let _ = tx.send(HubMsg::RepoMade { client, id, name: slug, result });
        });
    }

    pub(super) fn designs(&self, added: Option<String>) -> Response {
        let home = &self.cfg.paths.home;
        let repos: std::collections::BTreeSet<&String> = self.settings.groups.iter().flat_map(|g| &g.repos).collect();
        let used = repos.into_iter().filter_map(|r| crate::design::of(std::path::Path::new(r)).map(|d| tessel_proto::design::DesignUse { repo: r.clone(), name: d.name })).collect();
        Response::Designs { designs: crate::design::all(home), default: crate::design::default(home), used, added }
    }

    pub(super) fn design_use(&mut self, client: ClientId, id: u64, repo: String, slug: String) {
        let (home, tx) = (self.cfg.paths.home.clone(), self.tx.clone());
        let token = self.sign_in_env().into_iter().find(|(k, _)| k == "GH_TOKEN").map(|(_, v)| v);
        let known = self.settings.groups.iter().any(|g| g.repos.contains(&repo));
        tokio::spawn(async move {
            let result = if known { use_design(&home, std::path::Path::new(&repo), &slug, token.as_deref()).await } else { Err(format!("{repo} isn't one of your projects")) };
            let _ = tx.send(HubMsg::DesignPut { client, id, result });
        });
    }

    pub(super) fn repo_made(&mut self, client: ClientId, id: u64, name: String, result: Result<(String, String), RpcError>) {
        let result = result.map(|(path, url)| {
            self.keep_project(&name, &path);
            Response::Repo { path, url }
        });
        self.respond(client, id, result);
    }

    pub(super) fn keep_project(&mut self, name: &str, path: &str) {
        if self.settings.groups.iter().any(|g| g.repos.iter().any(|r| r == path)) {
            return;
        }
        let mut next = self.settings.clone();
        next.groups.push(tessel_proto::Group { name: name.to_owned(), repos: vec![path.to_owned()], links: Vec::new() });
        if save_settings(&self.cfg.paths.settings(), &next).is_ok() {
            self.settings = next;
            self.tell_everyone(Event::Settings { settings: self.settings.clone() });
        }
    }
}

async fn use_design(home: &std::path::Path, repo: &std::path::Path, slug: &str, token: Option<&str>) -> Result<(), String> {
    let own = crate::board::factory(repo).decides_itself;
    if own && crate::board::git(repo, &["symbolic-ref", "-q", "HEAD"]).is_none() {
        return Err(format!("{} isn't on a branch right now, so the design can't be committed there", repo.display()));
    }
    let name = crate::design::put(home, slug, repo)?;
    if !own {
        return Ok(());
    }
    let subject = format!("chore: use the {name} design");
    for args in [vec!["add", crate::design::DIR], vec!["-c", "user.name=tessel", "-c", "user.email=tessel@users.noreply.github.com", "commit", "-qm", subject.as_str(), "--", crate::design::DIR]] {
        let out = tokio::process::Command::new("git").arg("-C").arg(repo).args(&args).output().await.map_err(|e| e.to_string())?;
        let same = String::from_utf8_lossy(&out.stdout).contains("nothing to commit") || String::from_utf8_lossy(&out.stdout).contains("nothing added to commit");
        if !out.status.success() && !same {
            return Err(format!("git {}: {}", args[0], String::from_utf8_lossy(&out.stderr).trim()));
        }
    }
    bring_up_to_date(repo, token).await
}

const GOAL_SETTINGS: &str = "[factory]\nmerge = \"auto\"\nrisky = \"auto\"\ndecide = \"self\"\nactions = \"off\"\n";

const ACTIONS_OFF: [&str; 6] = ["api", "-X", "PUT", "repos/{owner}/{repo}/actions/permissions", "-F", "enabled=false"];

async fn make_repo(home: &std::path::Path, slug: &str, owner: Option<&str>, design: Option<(&std::path::Path, &str)>, env: &[(String, String)]) -> Result<(String, String), String> {
    if slug.is_empty() {
        return Err("the repository needs a name".into());
    }
    if let Some((kept, name)) = design.filter(|(kept, name)| !crate::design::all(kept).iter().any(|d| d.slug == crate::design::slug(name))) {
        let have = crate::design::all(kept).into_iter().map(|d| d.slug).collect::<Vec<_>>().join(", ");
        return Err(format!("there's no design called {name}. there are: {have}, or none"));
    }
    let apps = home.join("apps");
    std::fs::create_dir_all(&apps).map_err(|e| e.to_string())?;
    let path = apps.join(slug);
    if path.join(".git").is_dir() {
        return Err(format!("{} exists already", path.display()));
    }
    let full = owner.map(str::trim).filter(|o| !o.is_empty()).map_or_else(|| slug.to_owned(), |o| format!("{o}/{slug}"));
    let out = tokio::process::Command::new("gh")
        .args(["repo", "create", &full, "--private", "--add-readme", "--clone"])
        .current_dir(&apps)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| format!("running gh: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if why.contains("403") || why.to_lowercase().contains("permission") { format!("no access to create a repository in {}: {why}", owner.unwrap_or("your account")) } else { why });
    }
    let off = tokio::process::Command::new("gh")
        .args(ACTIONS_OFF)
        .current_dir(&path)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| format!("running gh: {e}"))?;
    if !off.status.success() {
        eprintln!("tesseld: couldn't turn GitHub Actions off in {full}: {}", String::from_utf8_lossy(&off.stderr).trim());
    }
    let dir = path.join(".tessel");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("settings.toml"), GOAL_SETTINGS).map_err(|e| e.to_string())?;
    if let Some((kept, name)) = design {
        crate::design::put(kept, name, &path)?;
    }
    for args in [vec!["add", ".tessel"], vec!["-c", "user.name=tessel", "-c", "user.email=tessel@users.noreply.github.com", "commit", "-qm", "chore: let tessel merge its proved work"], vec!["push", "-q", "origin", "HEAD"]] {
        let out = tokio::process::Command::new("git").arg("-C").arg(&path).args(&args).envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str()))).output().await.map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!("setting it up: git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
        }
    }
    let url = tokio::process::Command::new("git").arg("-C").arg(&path).args(["remote", "get-url", "origin"]).output().await.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default();
    Ok((path.to_string_lossy().into_owned(), url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_repo_tessel_owns_follows_its_main_unless_someone_is_working_in_it() {
        let root = std::env::temp_dir().join(format!("tessel-current-{}", uuid::Uuid::new_v4().simple()));
        let (origin, other, here) = (root.join("origin.git"), root.join("other"), root.join("here"));
        let git = |dir: &std::path::Path, args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        std::fs::create_dir_all(&other).unwrap();
        git(&root, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
        git(&other, &["init", "-q", "-b", "main"]);
        git(&other, &["remote", "add", "origin", origin.to_str().unwrap()]);
        std::fs::write(other.join("a.txt"), "one\n").unwrap();
        git(&other, &["add", "-A"]);
        git(&other, &["commit", "-qm", "one"]);
        git(&other, &["push", "-q", "-u", "origin", "main"]);
        git(&root, &["clone", "-q", origin.to_str().unwrap(), here.to_str().unwrap()]);
        git(&here, &["checkout", "-q", "--detach"]);
        std::fs::write(other.join("a.txt"), "two\n").unwrap();
        git(&other, &["commit", "-qam", "two"]);
        git(&other, &["push", "-q", "origin", "main"]);

        bring_up_to_date(&here, None).await.unwrap();
        assert_eq!(git(&here, &["log", "-1", "--format=%s"]), "two", "a detached checkout moves to the new main");

        std::fs::write(other.join("a.txt"), "three\n").unwrap();
        git(&other, &["commit", "-qam", "three"]);
        git(&other, &["push", "-q", "origin", "main"]);
        std::fs::write(here.join("wip.txt"), "mine\n").unwrap();
        bring_up_to_date(&here, None).await.unwrap();
        assert_eq!(git(&here, &["log", "-1", "--format=%s"]), "two", "someone's changes there: it doesn't move");
        std::fs::remove_file(here.join("wip.txt")).unwrap();
        git(&here, &["checkout", "-q", "-b", "experiment"]);
        bring_up_to_date(&here, None).await.unwrap();
        assert_eq!(git(&here, &["log", "-1", "--format=%s"]), "two", "on another branch: it doesn't move");

        git(&here, &["checkout", "-q", "main"]);
        git(&here, &["config", "user.name", "t"]);
        git(&here, &["config", "user.email", "t@t"]);
        std::fs::write(here.join("goal.md"), "the goal\n").unwrap();
        git(&here, &["add", "-A"]);
        git(&here, &["commit", "-qm", "goal"]);
        bring_up_to_date(&here, None).await.unwrap();
        assert_eq!(git(&here, &["log", "--format=%s"]), "goal\nthree\ntwo\none", "what was committed here goes on top of the new main");
        assert_eq!(git(&origin, &["log", "-1", "--format=%s", "main"]), "goal", "and out to where workers get it");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_repo_that_makes_its_own_calls_decides_what_would_wait_on_you_twice_at_most() {
        let mut t: tessel_proto::task::Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "Shell", "repo": "/r", "created_ms": 1, "updated_ms": 1, "state": "review"})).unwrap();
        t.ask = Some("The reviewer still wants changes after 3 rounds: no time limit on the lookup".into());
        assert!(!decides_now(&t, 10_000), "it lets a moment pass first");
        assert!(decides_now(&t, OWN_WAIT_MS));
        let mut held = t.clone();
        held.ask = None;
        held.failure = Some(tessel_proto::task::FailureClass::VerifyFailed);
        assert!(decides_now(&held, OWN_WAIT_MS), "a hold on its checks is a call it makes too");
        held.failure = Some(tessel_proto::task::FailureClass::Infra);
        assert!(!decides_now(&held, OWN_WAIT_MS), "a broken sandbox is the supervisor's, not a call");
        let mut twice = t.clone();
        for _ in 0..OWN_CALLS {
            twice.notes.push(tessel_proto::task::TaskNote { at_ms: 1, by: "decided".into(), text: format!("{OWN_CALL}x") });
        }
        assert!(!decides_now(&twice, OWN_WAIT_MS), "twice, then it's yours");
        let mut running = t.clone();
        running.state = TaskState::Running;
        assert!(!decides_now(&running, OWN_WAIT_MS));
        let mut plan = t.clone();
        plan.plan = true;
        assert!(!decides_now(&plan, OWN_WAIT_MS), "deciding for a whole plan means planning it again: that's the goal's call, not a task's");
    }

    #[test]
    fn away_is_twenty_quiet_minutes() {
        assert!(!away(1_000_000, 1_000_000 + 19 * 60 * 1000));
        assert!(away(1_000_000, 1_000_000 + 20 * 60 * 1000));
        assert!(away(0, 10_000_000), "nobody has done anything yet: nobody is here");
    }

    #[test]
    fn an_app_made_for_a_goal_merges_its_own_proved_work_risky_or_not() {
        let dir = std::env::temp_dir().join(format!("tessel-goal-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join(".tessel")).unwrap();
        std::fs::write(dir.join(".tessel/settings.toml"), GOAL_SETTINGS).unwrap();
        let f = crate::board::factory(&dir);
        assert!(crate::board::merges_itself(&f, false, Some(tessel_proto::task::Risk::High)));
        assert!(f.actions_off, "and everyone who works on it knows GitHub Actions is off");
        assert!(f.decides_itself, "and makes its own calls: nobody waits on a person for a repo tessel made");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_repository_name_is_what_github_takes() {
        assert_eq!(repo_slug("Habit Tracker!"), "habit-tracker");
        assert_eq!(repo_slug("  my_app.v2 "), "my_app.v2");
        assert_eq!(repo_slug("!!!"), "");
    }
}
