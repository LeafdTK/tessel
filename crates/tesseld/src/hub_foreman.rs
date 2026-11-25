use super::*;

const FOREMAN: &str = "You run the software factory for this repository. The person talks to you from tessel's factory terminal. You don't write code: you run the board through the tessel_task tool.
- list: every task here with its state.
- show (id): its spec, notes, changes, proof and review.
- add (title, spec): files work. ready: true starts it when a slot is free; after: ids it waits on. Split big asks into small tasks that each land on their own.
- start, land, drop, clear (id); tell (id, text) sends a task's agent what to change; choose (id, index) picks one of its options.
Ids work by their first characters; the person writes them as @id. List before acting on several tasks. Do what was asked, then answer in one or two short lines saying what you did.";

fn foremen_path(home: &Path) -> std::path::PathBuf {
    home.join("foreman.json")
}

fn load_foremen(home: &Path) -> HashMap<String, SessionId> {
    std::fs::read(foremen_path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

impl Hub {
    pub(super) fn foreman(&mut self, repo: String, text: String) -> Result<Response, RpcError> {
        let repo = if repo.starts_with('~') { crate::projects::expand(&repo).to_string_lossy().into_owned() } else { repo };
        if !Path::new(&repo).is_dir() {
            return Err(RpcError::new(ErrorCode::Invalid, format!("{repo} is not a directory")));
        }
        let home = self.cfg.paths.home.clone();
        let mut all = load_foremen(&home);
        let live = all.get(&repo).copied().filter(|s| self.sessions.contains_key(s));
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Ok(Response::Foreman { session: live });
        }
        if let Some(s) = live {
            if self.send_user(s, Uuid::new_v4(), text, Vec::new()).is_err() {
                return Err(RpcError::new(ErrorCode::Invalid, "the factory agent couldn't take that now"));
            }
            return Ok(Response::Foreman { session: Some(s) });
        }
        let create = Create {
            cmd_id: Uuid::new_v4(),
            cwd: repo.clone(),
            goal: Some("Factory".into()),
            prompt: Some(format!("{FOREMAN}\n\n{text}")),
            attachments: Vec::new(),
            model: Some(self.settings.role("plan")),
            parent: None,
            fork: None,
            task: None,
        };
        match self.create_session(create, repo.clone(), None)? {
            Response::Session { summary } => {
                all.insert(repo, summary.id);
                if let Ok(b) = serde_json::to_vec_pretty(&all) {
                    let _ = std::fs::write(foremen_path(&home), b);
                }
                Ok(Response::Foreman { session: Some(summary.id) })
            }
            other => Ok(other),
        }
    }
}
