use super::*;
use crate::peer::{Chat, Who};
use tessel_proto::{AllowRule, Allowed};

const FOR_A_PERSON: [&str; 3] = ["session.allow", "session.mode", "daemon.set"];
const FOREMAN_SETS: [&str; 6] = ["land", "autonomy", "bother", "auto_merge", "paused", "groups"];

fn path(home: &Path) -> std::path::PathBuf {
    home.join("allowed.json")
}

pub(super) fn load(home: &Path) -> Vec<Allowed> {
    std::fs::read(path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save(home: &Path, allowed: &[Allowed]) -> Result<(), RpcError> {
    let failed = |e: String| RpcError::new(ErrorCode::Internal, format!("couldn't save what's always allowed: {e}"));
    let bytes = serde_json::to_vec_pretty(allowed).map_err(|e| failed(e.to_string()))?;
    let part = home.join("allowed.json.part");
    std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, path(home))).map_err(|e| failed(e.to_string()))
}

pub(super) fn root(path: &str) -> String {
    let root = crate::board::repo_root(&crate::projects::expand(path));
    root.canonicalize().unwrap_or(root).to_string_lossy().into_owned()
}

impl Hub {
    pub(super) fn who_is(&self, peer: Option<i32>) -> Who {
        let known = crate::peer::Known {
            daemon: std::process::id() as i32,
            agents: self.sessions.values().filter_map(|l| l.agent.as_ref()?.pid()).map(|p| p as i32).collect(),
            terms: self.terms.values().filter(|t| !t.mirror && t.info.exited.is_none()).map(|t| (t.pid, t.by_person)).collect(),
            seen: self.procs_seen.lock().unwrap().iter().map(|(pid, (_, at))| (*pid, *at)).collect(),
            claude_started_daemon: std::env::var_os("CLAUDECODE").is_some(),
        };
        crate::peer::who(peer, &known, crate::peer::look)
    }

    pub(super) fn chat_of(&self, peer: Option<i32>) -> Option<Chat> {
        let agents = self.sessions.iter().filter_map(|(s, l)| Some((l.agent.as_ref()?.pid()? as i32, *s))).collect();
        crate::peer::chat(peer, &agents, &self.procs_seen.lock().unwrap(), crate::peer::look)
    }

    pub(super) fn is_person(&self, client: ClientId) -> bool {
        self.clients.get(&client).is_some_and(|c| c.person)
    }

    pub(super) fn typed_in(&mut self, client: ClientId, term: TermId) {
        if !self.is_person(client)
            && let Some(t) = self.terms.get_mut(&term)
        {
            t.by_person = false;
        }
    }

    pub(super) fn only_a_person(&self, client: ClientId) -> Result<(), RpcError> {
        if self.is_person(client) {
            return Ok(());
        }
        Err(RpcError::new(ErrorCode::Conflict, "only a person can change this: use the app, or a terminal no agent has typed in"))
    }

    pub(super) fn agent_may(&self, client: ClientId, req: &Request) -> Result<(), RpcError> {
        let may = match req {
            Request::PermissionRespond { .. } | Request::SessionSetMode { .. } | Request::TeamDecide { .. } => false,
            Request::ConnectionAdd { .. } | Request::ConnectionNew { .. } | Request::ConnectionRemove { .. } | Request::ConnectionKey { .. } | Request::ConnectionSignIn { .. } | Request::ConnectionSignedIn { .. } | Request::ConnectionMode { .. } => false,
            Request::ProfileSet { profile } => crate::profile::load(&self.cfg.paths.home).answers_the_same_people(profile),
            Request::UiExec { cmd, .. } => !FOR_A_PERSON.contains(&cmd.trim()),
            Request::SetSettings { patch } => self.asks_as_foreman(client) && patch.as_object().is_none_or(|p| p.keys().all(|k| FOREMAN_SETS.contains(&k.as_str()))),
            _ => true,
        };
        if may { Ok(()) } else { self.only_a_person(client) }
    }

    pub(super) fn repo_of(&self, session: SessionId) -> Option<String> {
        let meta = &self.sessions.get(&session)?.state.meta;
        Some(root(meta.worktree.as_ref().map_or(&meta.cwd, |w| &w.repo)))
    }

    fn allowed_in(&self, repo: &str) -> Vec<AllowRule> {
        self.allowed.iter().filter(|a| a.repo == repo).map(|a| a.rule.clone()).collect()
    }

    fn told_in(&self, repo: &str) -> Vec<AllowRule> {
        self.allowed_in(repo).into_iter().filter(|r| !self.is_connection_rule(r)).collect()
    }

    pub(super) fn is_allowed(&self, repo: &str, rule: &AllowRule) -> bool {
        self.allowed.iter().any(|a| a.repo == repo && a.rule == *rule)
    }

    pub(super) fn forget_allowed(&mut self, tools: &str) {
        let (gone, left): (Vec<Allowed>, Vec<Allowed>) = self.allowed.iter().cloned().partition(|a| a.rule.tool.starts_with(tools));
        if gone.is_empty() {
            return;
        }
        if let Err(e) = save(&self.cfg.paths.home, &left) {
            eprintln!("tesseld: {}", e.message);
        }
        self.allowed = left;
        gone.iter().map(|a| a.repo.as_str()).collect::<HashSet<_>>().into_iter().for_each(|r| self.tell_all_allowed(r));
    }

    pub(super) fn tell_allowed(&self, session: SessionId) {
        if self.allowed.is_empty() || self.kept_in(session) {
            return;
        }
        let rules = self.repo_of(session).map(|r| self.told_in(&r)).unwrap_or_default();
        if !rules.is_empty()
            && let Some(agent) = self.sessions.get(&session).and_then(|l| l.agent.as_ref())
        {
            agent.set_allowed(&rules, &self.asks_always(session));
        }
    }

    fn asks_always(&self, session: SessionId) -> Vec<String> {
        self.connections_ask(session).into_iter().chain(self.dm_asks(session)).collect()
    }

    fn tell_all_allowed(&self, repo: &str) {
        let rules = self.told_in(repo);
        let mut roots: HashMap<String, String> = HashMap::new();
        for (id, live) in &self.sessions {
            let Some(agent) = live.agent.as_ref().filter(|_| !self.kept_in(*id)) else { continue };
            let folder = live.state.meta.worktree.as_ref().map_or(&live.state.meta.cwd, |w| &w.repo);
            if roots.entry(folder.clone()).or_insert_with(|| root(folder)) == repo {
                agent.set_allowed(&rules, &self.asks_always(*id));
            }
        }
    }

    pub(super) fn always_allow(&mut self, client: ClientId, session: SessionId, request_id: tessel_proto::RequestId, rules: Vec<AllowRule>) -> Result<Response, RpcError> {
        self.only_a_person(client)?;
        let live = self.sessions.get(&session).ok_or_else(|| not_found(session))?;
        let repo = self.repo_of(session).ok_or_else(|| not_found(session))?;
        let Some(request) = live.state.pending_request(&request_id).cloned() else {
            let have = self.allowed_in(&repo);
            return if !rules.is_empty() && rules.iter().all(|r| have.contains(r)) { Ok(Response::Ack) } else { Err(RpcError::new(ErrorCode::NotFound, "that request isn't waiting any more")) };
        };
        if live.agent.is_none() {
            return Err(RpcError::new(ErrorCode::Conflict, "the agent is no longer running"));
        }
        if self.kept_in(session) || request.always.is_empty() {
            return Err(RpcError::new(ErrorCode::Invalid, "this one can only be allowed once"));
        }
        if rules != request.always {
            return Err(RpcError::new(ErrorCode::Invalid, "that isn't what this request offers to always allow"));
        }
        let mut allowed = self.allowed.clone();
        let have = self.allowed_in(&repo);
        for rule in rules.into_iter().filter(|r| !have.contains(r)) {
            allowed.push(Allowed { id: Uuid::new_v4().simple().to_string()[..8].to_owned(), repo: repo.clone(), rule, since_ms: now_ms() });
        }
        save(&self.cfg.paths.home, &allowed)?;
        self.allowed = allowed;
        self.tell_all_allowed(&repo);
        let decision = tessel_proto::PermissionDecision::Allow { updated_input: None };
        if let Some(agent) = self.sessions.get(&session).and_then(|l| l.agent.as_ref()) {
            agent.answer(&request, &decision);
        }
        self.apply(session, Input::Answered { request_id, decision }).map(|_| Response::Ack)
    }

    pub(super) fn list_allowed(&self, repo: Option<&str>) -> Response {
        let repo = repo.map(root);
        Response::Allowed { allowed: self.allowed.iter().filter(|a| repo.as_ref().is_none_or(|r| *r == a.repo)).cloned().collect() }
    }

    pub(super) fn remove_allowed(&mut self, client: ClientId, id: &str) -> Result<Response, RpcError> {
        self.only_a_person(client)?;
        if let Some(gone) = self.allowed.iter().find(|a| a.id == id).cloned() {
            let left: Vec<Allowed> = self.allowed.iter().filter(|a| a.id != id).cloned().collect();
            save(&self.cfg.paths.home, &left)?;
            self.allowed = left;
            self.tell_all_allowed(&gone.repo);
        }
        Ok(self.list_allowed(None))
    }
}
