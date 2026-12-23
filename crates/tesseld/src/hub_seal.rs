use super::*;
use super::flow::Fact;
use tessel_proto::task::{FailureClass, TaskEventKind as Kind, TaskState};

const CHANGES_SAID: usize = 5;

fn named(root: &Path) -> String {
    root.file_name().map_or_else(|| root.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

impl Hub {
    fn seal_works(&self) -> bool {
        self.seal_down.is_none() && self.seal_unread.is_none()
    }

    pub(super) fn say_what_waits(&mut self, session: SessionId) {
        let Some(held) = self.place_of(session).and_then(|(cwd, repo)| crate::held::of(Path::new(&cwd)).or_else(|| crate::held::of(Path::new(&repo)))) else { return };
        let mut changes = held.changes(&crate::held::now(&held.root));
        if changes.is_empty() {
            return;
        }
        let more = changes.len().saturating_sub(CHANGES_SAID);
        changes.truncate(CHANGES_SAID);
        if more > 0 {
            changes.push(format!("{more} more"));
        }
        let text = format!(
            "{} is sealed, and its settings aren't the ones you accepted, so its agents still run with those. What changed: {}. If you want it, run `tesselctl seal {}`",
            named(&held.root),
            changes.join("; "),
            held.root.display()
        );
        let said = |i: &tessel_proto::Item| matches!(&i.body, tessel_proto::ItemBody::Notice { text: t, .. } if *t == text);
        if self.sessions.get(&session).is_some_and(|l| !l.state.items().iter().any(said)) {
            self.say_in(session, &text);
        }
    }

    pub(super) fn seal(&mut self, client: ClientId, folder: &str, accept: Option<String>) -> Result<Response, RpcError> {
        let folder = crate::projects::expand(folder);
        let Some(held) = crate::held::of(&folder) else {
            let root = crate::board::repo_root(&folder);
            let sealed = crate::held::sealed_root(&folder, &root);
            return Ok(Response::Seal { sealed: sealed.is_some(), root: sealed.unwrap_or(root).to_string_lossy().into_owned(), changes: Vec::new(), mark: None });
        };
        let (root, now) = (held.root.to_string_lossy().into_owned(), crate::held::now(&held.root));
        let changes = held.changes(&now);
        let Some(accept) = accept else {
            let mark = (!changes.is_empty()).then(|| Uuid::new_v4().simple().to_string()[..8].to_owned());
            if let Some(m) = &mark {
                self.seal_shown.insert(held.root, (m.clone(), now));
            }
            return Ok(Response::Seal { root, sealed: true, changes, mark });
        };
        self.only_a_person(client)?;
        let no = |why: String| RpcError::new(ErrorCode::Conflict, why);
        match self.seal_shown.get(&held.root) {
            Some((mark, shown)) if *mark == accept => {
                if *shown != now {
                    return Err(no(format!("{} changed again since you looked: look at it once more with `tesselctl seal {root}`", named(&held.root))));
                }
            }
            _ => return Err(no(format!("{accept} isn't what `tesselctl seal {root}` last showed: look at it once more"))),
        }
        let sealed = crate::held::accept(&self.cfg.paths.home, &held.root, now).map_err(no)?;
        self.seal_shown.remove(&held.root);
        self.triggers.loaded_ms = 0;
        let here: Vec<SessionId> = self.sessions.keys().copied().filter(|s| self.place_of(*s).is_some_and(|(cwd, repo)| Path::new(&repo).canonicalize().is_ok_and(|r| r.starts_with(&held.root)) || Path::new(&cwd).starts_with(&held.root))).collect();
        for s in here {
            if let Some(l) = self.sessions.get_mut(&s).filter(|l| l.agent.is_some()) {
                l.restart_when_idle = true;
            }
        }
        Ok(Response::Seal { root, sealed, changes: Vec::new(), mark: None })
    }

    fn place_of(&self, session: SessionId) -> Option<(String, String)> {
        let meta = &self.sessions.get(&session)?.state.meta;
        Some((meta.cwd.clone(), meta.worktree.as_ref().map_or_else(|| meta.cwd.clone(), |w| w.repo.clone())))
    }

    pub(super) fn is_sealed(&self, session: SessionId) -> bool {
        match &self.egress {
            Some(e) => e.sealed(session),
            None => self.place_of(session).is_some_and(|(cwd, repo)| crate::held::sealed_root(Path::new(&cwd), Path::new(&repo)).is_some()),
        }
    }

    pub(super) fn seal_shut(&self, cwd: &str, repo: &str) -> Option<String> {
        if let Some(why) = &self.seal_unread {
            return Some(format!("tessel can't tell which repositories are sealed ({why}), so no agent starts. Put that file right, or remove it if none are, then restart tessel with `tesselctl daemon restart`"));
        }
        let why = self.seal_down.as_ref()?;
        let name = named(&crate::held::sealed_root(Path::new(cwd), Path::new(repo))?);
        Some(format!("{name} is sealed, and the only way out its agents have isn't running ({why}), so nothing starts in it. Restart tessel with `tesselctl daemon restart`, then try again"))
    }

    pub(super) fn shut_at(&self, folder: &str) -> Option<String> {
        if self.seal_works() {
            return None;
        }
        self.seal_shut(folder, &crate::board::repo_root(Path::new(folder)).to_string_lossy())
    }

    pub(super) fn chat_shut(&self, session: SessionId) -> Option<String> {
        if self.seal_works() {
            return None;
        }
        self.place_of(session).and_then(|(cwd, repo)| self.seal_shut(&cwd, &repo))
    }

    pub(super) fn task_shut(&self, id: &str) -> Option<String> {
        if self.seal_works() {
            return None;
        }
        let t = self.tasks.get(id)?;
        std::iter::once(&t.repo).chain(t.also.iter().map(|a| &a.repo)).find_map(|r| self.shut_at(r))
    }

    pub(super) fn say_in(&mut self, session: SessionId, text: &str) {
        let said = |i: &tessel_proto::Item| matches!(&i.body, tessel_proto::ItemBody::Notice { text: t, .. } if t == text);
        if self.sessions.get(&session).is_some_and(|l| !l.state.items().last().is_some_and(said)) {
            let _ = self.apply(session, Input::Agent(AgentEvent::RequestFailed { message: text.to_owned() }));
        }
    }

    pub(super) fn hold_shut(&mut self, session: SessionId, why: &str) {
        self.say_in(session, why);
        if let Some(id) = self.task_of(session)
            && self.tasks.get(&id).is_some_and(|t| t.state != TaskState::Review && crate::machine::legal(t.state, TaskState::Review))
        {
            self.hold(&id, FailureClass::EnvBlocked, why);
            self.task_saved(&id);
        }
    }

    pub(super) fn back_to_draft(&mut self, id: &str, failure: FailureClass, why: String) {
        self.note(id, "tessel", why.clone());
        let _ = self.advance_fact(id, TaskState::Draft, Fact::new(Kind::Held, why).failed(failure));
    }

    pub(super) fn seal_lost(&mut self, why: String) {
        eprintln!("tesseld: the way out for sealed agents is gone: {why}");
        self.seal_down = Some(why);
        for session in self.sessions.keys().copied().collect::<Vec<_>>() {
            let Some(why) = self.chat_shut(session) else { continue };
            let running = self.sessions.get(&session).is_some_and(|l| l.agent.is_some());
            if !running && !self.proving.contains(&session) {
                continue;
            }
            self.cancel_proof(session);
            self.hold_shut(session, &why);
            if let Some(agent) = self.sessions.get(&session).and_then(|l| l.agent.as_ref()) {
                agent.kill();
            }
        }
    }
}
