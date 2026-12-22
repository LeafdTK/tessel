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
        let Some(q) = self.queued.get_mut(&session) else { return };
        let at = if q.get(index).is_some_and(|m| m.text == text) { Some(index) } else { q.iter().position(|m| m.text == text) };
        if let Some(at) = at {
            q.remove(at);
            self.save_queue();
            self.publish_summary(session, now_ms());
        }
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
