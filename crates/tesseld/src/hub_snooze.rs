use super::*;
use tessel_proto::task::{Snoozed, Task};

fn path(home: &Path) -> std::path::PathBuf {
    home.join("snoozed.json")
}

pub(super) fn load(home: &Path) -> HashMap<SessionId, Snoozed> {
    std::fs::read(path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub(super) fn session_mark(s: &SessionSummary) -> String {
    let seq = s.attention.as_ref().map(|a| a.seq.to_string()).unwrap_or_default();
    let asking = s.asking.as_ref().map(|r| r.0.clone()).unwrap_or_default();
    format!("{seq}|{asking}")
}

pub(super) fn task_mark(t: &Task) -> String {
    format!("{}|{}", t.state.word(), t.ask.as_deref().unwrap_or(""))
}

impl Hub {
    pub(super) fn snooze_session(&mut self, session: SessionId, until_ms: Option<Millis>) -> Result<Response, RpcError> {
        let Some(live) = self.sessions.get(&session) else { return Err(not_found(session)) };
        let now = now_ms();
        match until_ms.filter(|&u| u > now) {
            Some(until_ms) => {
                let on = session_mark(&live.state.summary(now));
                self.snoozed.insert(session, Snoozed { until_ms, on });
            }
            None => {
                self.snoozed.remove(&session);
            }
        }
        let live: HashSet<SessionId> = self.sessions.keys().copied().collect();
        self.snoozed.retain(|s, z| live.contains(s) && z.until_ms > now);
        if let Ok(b) = serde_json::to_vec(&self.snoozed) {
            let _ = std::fs::write(path(&self.cfg.paths.home), b);
        }
        self.publish_summary(session, now);
        Ok(Response::Ack)
    }

    pub(super) fn snooze_task(&mut self, id: &str, until_ms: Option<Millis>) -> Result<Response, RpcError> {
        let now = now_ms();
        let Some(t) = self.tasks.get_mut(id) else { return Err(RpcError::new(ErrorCode::NotFound, format!("there's no task {id}"))) };
        t.snoozed = until_ms.filter(|&u| u > now).map(|until_ms| Snoozed { until_ms, on: task_mark(t) });
        self.task_saved(id);
        Ok(Response::Task { task: self.tasks[id].clone() })
    }
}
