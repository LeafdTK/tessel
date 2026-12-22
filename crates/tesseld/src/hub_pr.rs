use super::*;
use crate::prwatch::{self, To};

impl Hub {
    pub(super) fn read_pr_feedback(&self, client: ClientId, id: u64, session: SessionId) -> Option<Result<Response, RpcError>> {
        let read = self.pr_read.clone();
        self.in_workdir(client, id, session, move |dir| async move {
            let feedback = prwatch::here(&dir).await.map_err(|e| RpcError::new(ErrorCode::Invalid, e))?;
            read.lock().unwrap().insert(session, feedback.clone());
            Ok(Response::PrFeedback { feedback })
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn send_pr_feedback(&self, client: ClientId, id: u64, cmd_id: Uuid, session: SessionId, ids: Vec<String>, text: String, queue: bool) -> Option<Result<Response, RpcError>> {
        if self.done.contains_key(&cmd_id) {
            return Some(Ok(Response::Ack));
        }
        let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
        let dir = std::path::PathBuf::from(&live.state.meta.cwd);
        let (read, tx) = (self.pr_read.clone(), self.tx.clone());
        tokio::spawn(async move {
            let result = picked(&dir, session, &read, &ids, &text).await;
            let _ = tx.send(HubMsg::PrPicked { client, id, cmd_id, session, queue, result });
        });
        None
    }

    pub(super) fn pr_feedback_picked(&mut self, cmd_id: Uuid, session: SessionId, ids: Vec<String>, text: String, queue: bool) -> Result<Response, RpcError> {
        if self.done.contains_key(&cmd_id) {
            return Ok(Response::Ack);
        }
        if queue && (self.held_at_limit(session) || self.sessions.get(&session).is_some_and(|l| l.state.turn_open())) {
            self.enqueue(session, text, Vec::new());
        } else {
            self.send_user(session, cmd_id, text, Vec::new())?;
        }
        let followed: Vec<String> = self.tasks.values().filter(|t| t.session == Some(session) && t.pr.is_some()).map(|t| t.id.clone()).collect();
        if !followed.is_empty() {
            for task in followed {
                self.pr_followed.entry(task).or_default().seen.extend(ids.iter().cloned());
            }
            prwatch::save(&self.cfg.paths.home, &self.pr_followed);
        }
        self.remember(cmd_id, Response::Ack);
        Ok(Response::Ack)
    }
}

async fn picked(dir: &Path, session: SessionId, read: &std::sync::Mutex<HashMap<SessionId, tessel_proto::PrFeedback>>, ids: &[String], text: &str) -> Result<(Vec<String>, String), RpcError> {
    let all_there = |f: &tessel_proto::PrFeedback| {
        let have = f.ids();
        ids.iter().all(|i| have.contains(i))
    };
    let kept = read.lock().unwrap().get(&session).cloned().filter(|f| !ids.is_empty() && all_there(f));
    let whole = match kept {
        Some(f) => f,
        None => {
            let f = prwatch::here(dir).await.map_err(|e| RpcError::new(ErrorCode::Invalid, e))?;
            read.lock().unwrap().insert(session, f.clone());
            f
        }
    };
    if !all_there(&whole) {
        return Err(RpcError::new(ErrorCode::Conflict, "Some of that isn't on the pull request any more. Read it again."));
    }
    let chosen = whole.only(|id| ids.is_empty() || ids.iter().any(|i| i == id));
    let sent = chosen.ids();
    if sent.is_empty() {
        return Err(RpcError::new(ErrorCode::Invalid, "Nothing to send: no failed checks, comments or conflicts."));
    }
    let branch = crate::ship::git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await.unwrap_or_default();
    let theirs = crate::start::pushes_to(dir, &branch).await.is_some();
    let message = prwatch::message(&chosen, To::Chat { theirs });
    Ok((sent, if text.trim().is_empty() { message } else { format!("{}\n\n{message}", text.trim()) }))
}
