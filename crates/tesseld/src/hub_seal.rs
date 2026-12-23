use super::*;
use super::flow::Fact;
use tessel_proto::task::{FailureClass, TaskEventKind as Kind, TaskState};

impl Hub {
    fn place_of(&self, session: SessionId) -> Option<(String, String)> {
        let meta = &self.sessions.get(&session)?.state.meta;
        Some((meta.cwd.clone(), meta.worktree.as_ref().map_or_else(|| meta.cwd.clone(), |w| w.repo.clone())))
    }

    pub(super) fn is_sealed(&self, session: SessionId) -> bool {
        match &self.egress {
            Some(e) => e.sealed(session),
            None => self.place_of(session).is_some_and(|(cwd, repo)| crate::sandbox::config(Path::new(&cwd), Path::new(&repo)).sealed),
        }
    }

    pub(super) fn seal_shut(&self, cwd: &str, repo: &str) -> Option<String> {
        let why = self.seal_down.as_ref()?;
        crate::sandbox::config(Path::new(cwd), Path::new(repo)).sealed.then(|| {
            let name = Path::new(repo).file_name().map_or_else(|| repo.to_owned(), |n| n.to_string_lossy().into_owned());
            format!("{name} is sealed, and the only way out its agents have isn't running ({why}), so nothing starts in it. Restart tessel with `tesselctl daemon restart`, then try again")
        })
    }

    pub(super) fn shut_at(&self, folder: &str) -> Option<String> {
        self.seal_down.as_ref()?;
        self.seal_shut(folder, &crate::board::repo_root(Path::new(folder)).to_string_lossy())
    }

    pub(super) fn chat_shut(&self, session: SessionId) -> Option<String> {
        self.seal_down.as_ref()?;
        self.place_of(session).and_then(|(cwd, repo)| self.seal_shut(&cwd, &repo))
    }

    pub(super) fn task_shut(&self, id: &str) -> Option<String> {
        self.seal_down.as_ref()?;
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
