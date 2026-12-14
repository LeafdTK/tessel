use super::*;
use tessel_proto::task::{TaskAct, TaskEventKind as Kind, TaskState};

const AWAY_MS: u64 = 20 * 60 * 1000;
const WAITED_MS: u64 = 10 * 60 * 1000;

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

    pub(super) fn repo_create(&mut self, client: ClientId, id: u64, name: String, owner: Option<String>) {
        let slug = repo_slug(&name);
        let tx = self.tx.clone();
        let env = self.sign_in_env();
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
        tokio::spawn(async move {
            let result = make_repo(&home, &slug, owner.as_deref(), &env).await.map_err(|e| RpcError::new(ErrorCode::Internal, e));
            let _ = tx.send(HubMsg::RepoMade { client, id, name: slug, result });
        });
    }

    pub(super) fn repo_made(&mut self, client: ClientId, id: u64, name: String, result: Result<(String, String), RpcError>) {
        let result = result.map(|(path, url)| {
            if !self.settings.groups.iter().any(|g| g.repos.contains(&path)) {
                let mut next = self.settings.clone();
                next.groups.push(tessel_proto::Group { name: name.clone(), repos: vec![path.clone()], links: Vec::new() });
                if save_settings(&self.cfg.paths.settings(), &next).is_ok() {
                    self.settings = next;
                    self.tell_everyone(Event::Settings { settings: self.settings.clone() });
                }
            }
            Response::Repo { path, url }
        });
        self.respond(client, id, result);
    }
}

const GOAL_SETTINGS: &str = "[factory]\nmerge = \"auto\"\nrisky = \"auto\"\n";

async fn make_repo(home: &std::path::Path, slug: &str, owner: Option<&str>, env: &[(String, String)]) -> Result<(String, String), String> {
    if slug.is_empty() {
        return Err("the repository needs a name".into());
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
    let dir = path.join(".tessel");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("settings.toml"), GOAL_SETTINGS).map_err(|e| e.to_string())?;
    for args in [vec!["add", ".tessel/settings.toml"], vec!["-c", "user.name=tessel", "-c", "user.email=tessel@users.noreply.github.com", "commit", "-qm", "chore: let tessel merge its proved work"], vec!["push", "-q", "origin", "HEAD"]] {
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
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_repository_name_is_what_github_takes() {
        assert_eq!(repo_slug("Habit Tracker!"), "habit-tracker");
        assert_eq!(repo_slug("  my_app.v2 "), "my_app.v2");
        assert_eq!(repo_slug("!!!"), "");
    }
}
