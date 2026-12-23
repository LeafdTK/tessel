use super::*;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub(super) struct Queued {
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub late: bool,
}

fn path(home: &Path) -> std::path::PathBuf {
    home.join("queued.json")
}

pub(super) fn load(home: &Path) -> HashMap<SessionId, VecDeque<Queued>> {
    std::fs::read(path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

impl Hub {
    fn save_queue(&self) {
        let keep: HashMap<&SessionId, &VecDeque<Queued>> = self.queued.iter().filter(|(_, q)| !q.is_empty()).collect();
        if let Ok(b) = serde_json::to_vec(&keep) {
            let _ = std::fs::write(path(&self.cfg.paths.home), b);
        }
    }

    pub(super) fn enqueue(&mut self, session: SessionId, text: String, attachments: Vec<Attachment>) {
        let late = self.held_at_limit(session);
        self.queued.entry(session).or_default().push_back(Queued { text, attachments, late });
        self.save_queue();
        self.publish_summary(session, now_ms());
    }

    pub(super) fn unqueue(&mut self, session: SessionId, index: usize, text: &str) {
        if self.take_queued(session, index, text).is_some() {
            self.save_queue();
            self.publish_summary(session, now_ms());
        }
    }

    fn take_queued(&mut self, session: SessionId, index: usize, text: &str) -> Option<(usize, Queued)> {
        let q = self.queued.get_mut(&session)?;
        let at = if q.get(index).is_some_and(|m| m.text == text) { index } else { q.iter().position(|m| m.text == text)? };
        q.remove(at).map(|m| (at, m))
    }

    pub(super) fn move_queued(&mut self, session: SessionId, index: usize, text: &str, to: usize) -> Result<Response, RpcError> {
        let Some((_, m)) = self.take_queued(session, index, text) else {
            return Err(RpcError::new(ErrorCode::NotFound, "that message isn't in the queue any more"));
        };
        let q = self.queued.entry(session).or_default();
        q.insert(to.min(q.len()), m);
        self.save_queue();
        self.publish_summary(session, now_ms());
        Ok(Response::Ack)
    }

    pub(super) fn send_now(&mut self, cmd_id: Uuid, session: SessionId, index: usize, text: &str) -> Result<(), RpcError> {
        if !self.sessions.contains_key(&session) {
            return Err(not_found(session));
        }
        let Some((at, m)) = self.take_queued(session, index, text) else {
            return Err(RpcError::new(ErrorCode::NotFound, "that message isn't in the queue any more"));
        };
        let sent = self.send_user(session, cmd_id, m.text.clone(), m.attachments.clone());
        if sent.is_err() {
            self.queued.entry(session).or_default().insert(at, m);
        }
        self.save_queue();
        self.publish_summary(session, now_ms());
        sent
    }

    pub(super) fn deliver_queued(&mut self, session: SessionId) -> bool {
        let Some(next) = self.queued.get_mut(&session).and_then(|q| q.pop_front()) else { return false };
        self.save_queue();
        match self.send_user(session, Uuid::new_v4(), next.text.clone(), next.attachments.clone()) {
            Ok(()) => {
                self.publish_summary(session, now_ms());
                true
            }
            Err(e) => {
                eprintln!("tesseld: a queued message to {session} didn't go: {}", e.message);
                self.queued.entry(session).or_default().push_front(next);
                self.save_queue();
                false
            }
        }
    }
}
