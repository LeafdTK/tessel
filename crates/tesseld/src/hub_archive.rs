use super::*;

fn path(home: &Path) -> std::path::PathBuf {
    home.join("archived.json")
}

pub(super) fn load(home: &Path) -> HashMap<SessionId, Millis> {
    std::fs::read(path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

impl Hub {
    fn save_archived(&self) -> std::io::Result<()> {
        let home = &self.cfg.paths.home;
        let part = home.join("archived.json.part");
        std::fs::write(&part, serde_json::to_vec(&self.archived)?)?;
        std::fs::rename(part, path(home))
    }

    fn why_not_archive(&self, session: SessionId) -> Option<&'static str> {
        let live = self.sessions.get(&session)?;
        let s = live.state.summary(now_ms());
        if !live.state.pending().is_empty() {
            Some("this chat waits on your answer")
        } else if s.run_state.is_busy() || live.state.turn_open() {
            Some("this chat is still working")
        } else if s.background_tasks > 0 || !s.tasks.is_empty() {
            Some("this chat still has a command running")
        } else if self.queued.get(&session).is_some_and(|q| !q.is_empty()) {
            Some("this chat still has a message to send")
        } else if self.carries_on(session) {
            Some("this chat carries on when the usage limit resets")
        } else if s.run.as_ref().is_some_and(|r| !r.done()) {
            Some("this chat's workflow is still running")
        } else if self.proving.contains(&session) {
            Some("this chat's change is still being checked")
        } else if self.task_works_in(session) || self.task_will_tell(session) {
            Some("a task is still being worked on in this chat")
        } else {
            None
        }
    }

    pub(super) fn archive_session(&mut self, session: SessionId, on: bool) -> Result<Response, RpcError> {
        if !self.sessions.contains_key(&session) {
            return Err(not_found(session));
        }
        let now = now_ms();
        if !on {
            self.unarchive(session);
        } else if !self.archived.contains_key(&session) {
            if let Some(why) = self.why_not_archive(session) {
                return Err(RpcError::new(ErrorCode::Conflict, why));
            }
            self.archived.insert(session, now);
            if let Err(e) = self.save_archived() {
                self.archived.remove(&session);
                return Err(RpcError::new(ErrorCode::Internal, format!("couldn't archive it: {e}")));
            }
            if let Some(agent) = self.sessions.get(&session).and_then(|l| l.agent.as_ref()) {
                agent.kill();
            }
            let browser = self.browser.clone();
            tokio::spawn(async move { browser.close(session).await });
            let seq = self.sessions[&session].state.summary(now).last_seq;
            self.apply(session, Input::MarkSeen { seq })?;
            self.publish_summary(session, now);
        }
        Ok(Response::Session { summary: self.stamp(self.sessions[&session].state.summary(now)) })
    }

    pub(super) fn unarchive(&mut self, session: SessionId) {
        if self.archived.remove(&session).is_none() {
            return;
        }
        if let Err(e) = self.save_archived() {
            eprintln!("tesseld: couldn't save what's archived: {e}");
        }
        self.publish_summary(session, now_ms());
    }
}
