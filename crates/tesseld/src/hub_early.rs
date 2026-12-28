use super::*;

impl Hub {
    pub(super) fn try_out(&mut self, client: ClientId, id: u64, session: SessionId) -> Option<Result<Response, RpcError>> {
        let Some(live) = self.sessions.get(&session) else { return Some(Err(not_found(session))) };
        if let Some(why) = self.chat_shut(session) {
            return Some(Err(RpcError::new(ErrorCode::Conflict, why)));
        }
        let ws = std::path::PathBuf::from(&live.state.meta.cwd);
        let root = live.state.meta.worktree.as_ref().map_or_else(|| ws.clone(), |w| std::path::PathBuf::from(&w.repo));
        let (tx, no_comments) = (self.tx.clone(), self.settings.no_comments);
        let job = tokio::spawn(async move {
            let text = crate::proof::so_far(&ws, &root, no_comments, now_ms()).await.so_far();
            let _ = tx.send(HubMsg::Reply { client, id, result: Ok(Response::Said { text }) });
        });
        let jobs = self.proof_jobs.entry(session).or_default();
        jobs.retain(|j| !j.is_finished());
        jobs.push(job.abort_handle());
        None
    }
}
