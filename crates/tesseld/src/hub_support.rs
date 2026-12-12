use super::*;
use crate::support::{self, Ask, Heard, Op};

pub(super) struct Asked {
    pub session: SessionId,
    pub ask: Ask,
    pub out: Option<tokio::sync::mpsc::UnboundedSender<Op>>,
    pub since: u64,
    pub cost_at: f64,
    pub pushed: std::time::Instant,
    pub capped: bool,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Kept {
    #[serde(default)]
    threads: Vec<(Ask, SessionId)>,
    #[serde(default)]
    day: u64,
    #[serde(default)]
    spent: f64,
}

fn today() -> u64 {
    now_ms() / 86_400_000
}

impl Hub {
    fn support_file(&self) -> std::path::PathBuf {
        self.cfg.paths.home.join("support.json")
    }

    pub(super) fn support_load(&mut self) {
        let kept: Kept = std::fs::read(self.support_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        self.support_spent = (kept.day, kept.spent);
        for (ask, session) in kept.threads {
            if self.sessions.contains_key(&session) {
                self.asked_by.insert(session, ask.key());
                self.asked.insert(ask.key(), Asked { session, ask, out: None, since: 0, cost_at: 0.0, pushed: std::time::Instant::now(), capped: false });
            }
        }
    }

    fn support_save(&self) {
        let kept = Kept { threads: self.asked.values().map(|a| (a.ask.clone(), a.session)).collect(), day: self.support_spent.0, spent: self.support_spent.1 };
        if let Ok(b) = serde_json::to_vec(&kept) {
            let _ = std::fs::write(self.support_file(), b);
        }
    }

    pub(super) fn support_listen(&self) {
        if self.cfg.slack.is_some() {
            return;
        }
        let (heard_tx, mut heard_rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(support::listen(self.cfg.paths.home.clone(), heard_tx));
        let tx = self.tx.clone();
        tokio::spawn(async move {
            while let Some(h) = heard_rx.recv().await {
                if tx.send(HubMsg::SlackHeard(Box::new(h))).is_err() {
                    return;
                }
            }
        });
    }

    pub(super) fn slack_heard(&mut self, heard: Heard) {
        let ask = match heard {
            Heard::Stop { channel, thread } => {
                let key = format!("{channel}:{thread}");
                if let Some(s) = self.asked.get(&key).map(|a| a.session)
                    && let Some(agent) = self.sessions.get(&s).and_then(|l| l.agent.as_ref())
                {
                    agent.interrupt();
                }
                return;
            }
            Heard::Ask(a) => a,
        };
        if self.heard_ts.contains(&ask.ts) {
            return;
        }
        self.heard_ts.push_back(ask.ts.clone());
        if self.heard_ts.len() > 500 {
            self.heard_ts.pop_front();
        }
        let profile = crate::profile::load(&self.cfg.paths.home);
        if !support::allowed(&ask.user, &profile.slack_askers) {
            eprintln!("tesseld: slack: {} isn't in Who Can Ask, so tessel didn't answer", ask.user);
            return;
        }
        if self.support_spent.0 != today() {
            self.support_spent = (today(), 0.0);
        }
        let (home, stub, tx) = (self.cfg.paths.home.clone(), self.cfg.slack.clone(), self.tx.clone());
        let over = self.support_spent.1 >= profile.slack_day_usd;
        let day = profile.slack_day_usd;
        let known = self.asked.contains_key(&ask.key());
        tokio::spawn(async move {
            let Ok(api) = crate::slack::connect(home, stub).await else { return };
            if over {
                support::say(api.as_ref(), &ask, &format!("I've used today's budget for Slack questions (${day:.0}). It resets tomorrow, or raise it in tessel's settings under You.")).await;
                return;
            }
            let (asker, thread) = if known {
                let names = support::names(api.as_ref(), [ask.user.clone()]).await;
                (names.get(&ask.user).cloned().unwrap_or_else(|| "They".into()), String::new())
            } else {
                match support::thread(api.as_ref(), &ask).await {
                    Ok(t) => t,
                    Err(e) => {
                        support::say(api.as_ref(), &ask, &format!("I couldn't read this thread: {}", e.sentence())).await;
                        return;
                    }
                }
            };
            let _ = tx.send(HubMsg::SupportRead { ask: Box::new(ask), asker, thread, api });
        });
    }

    pub(super) fn support_read(&mut self, ask: Ask, asker: String, thread: String, api: Arc<dyn crate::slack::Api>) {
        let key = ask.key();
        let title = format!("Slack: {}", crate::activity::truncate(if ask.text.trim().is_empty() { "debug this" } else { ask.text.trim() }));
        let existing = self.asked.get(&key).map(|a| a.session).filter(|s| self.sessions.contains_key(s));
        let (session, text) = match existing {
            Some(s) => (s, support::follow_up(&asker, &ask.text)),
            None => {
                let cwd = self.cfg.paths.home.join("support");
                let _ = std::fs::create_dir_all(&cwd);
                let cwd = cwd.to_string_lossy().into_owned();
                let mut linked = self.known_roots();
                linked.retain(|r| Path::new(r).is_dir());
                let c = Create { cmd_id: Uuid::new_v4(), cwd: cwd.clone(), goal: Some(title.clone()), prompt: None, attachments: Vec::new(), model: Some(self.settings.role("support")), parent: None, fork: None, task: None, linked };
                let Ok(Response::Session { summary }) = self.create_session(c, cwd, None) else { return };
                (summary.id, support::prompt(&asker, &ask.text, &thread))
            }
        };
        let since = self.sessions.get(&session).and_then(|l| l.state.items().iter().map(|i| i.seq).max()).unwrap_or(0);
        let cost_at = self.sessions.get(&session).map_or(0.0, |l| l.state.cost_usd());
        let out = Some(support::spawn(api, ask.clone(), title));
        self.asked_by.insert(session, key.clone());
        self.asked.insert(key, Asked { session, ask, out, since, cost_at, pushed: std::time::Instant::now(), capped: false });
        self.support_save();
        if let Err(e) = self.send_user(session, Uuid::new_v4(), text, Vec::new()) {
            self.support_says(session, format!("I couldn't start: {}", e.message));
        }
    }

    fn support_says(&mut self, session: SessionId, text: String) {
        let Some(key) = self.asked_by.get(&session).cloned() else { return };
        if let Some(out) = self.asked.get_mut(&key).and_then(|a| a.out.take()) {
            let _ = out.send(Op::Done { text, steps: Vec::new() });
        }
    }

    pub(super) fn support_guard(&self, session: SessionId) -> Option<tessel_agent::backend::Guard> {
        self.asked_by.contains_key(&session).then(|| tessel_agent::backend::Guard { note: support::NOTE.to_owned(), allow: support::allow(), deny: support::deny() })
    }

    pub(super) fn support_progress(&mut self, session: SessionId, ended: bool) {
        let Some(key) = self.asked_by.get(&session).cloned() else { return };
        let ask_cap = crate::profile::load(&self.cfg.paths.home).slack_ask_usd;
        let Some(live) = self.sessions.get(&session) else { return };
        let Some(a) = self.asked.get_mut(&key) else { return };
        let Some(out) = a.out.clone() else { return };
        let items = live.state.items();
        let steps = support::steps(items, a.since);
        let spent = (live.state.cost_usd() - a.cost_at).max(0.0);
        if !ended && !a.capped && spent >= ask_cap {
            a.capped = true;
            if let Some(agent) = &live.agent {
                agent.interrupt();
            }
        }
        if ended {
            let mut text = support::answer(items, a.since).unwrap_or_else(|| "I stopped before I had an answer.".into());
            if a.capped {
                text.push_str(&format!("\n\n_I stopped at the ${ask_cap:.2} limit for one question: reply to have me keep going._"));
            }
            let _ = out.send(Op::Done { text, steps });
            a.out = None;
            a.capped = false;
            if self.support_spent.0 != today() {
                self.support_spent = (today(), 0.0);
            }
            self.support_spent.1 += spent;
            self.support_save();
        } else if a.pushed.elapsed() >= std::time::Duration::from_millis(1500) && !steps.is_empty() {
            a.pushed = std::time::Instant::now();
            let _ = out.send(Op::Steps(steps));
        }
    }
}
